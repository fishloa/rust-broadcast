use crate::support;

use std::collections::BTreeMap;
use std::time::Duration;

use broadcast_client::{
    Action, BufferEvent, Config, ErrorKind, Event, Session, Status, StreamKind,
};
use broadcast_common::clock33::Clock27;
use broadcast_core::ids::TrackId;
use broadcast_core::stage::Instant;
use buffering_runtime::{instant_micros, micros_as_duration};
use support::replay::{TS_PACKET, bitrate_bps, open_live};

/// The harness's microsecond clock as the session's `now`.
fn ts(us: u64) -> Instant {
    Instant::from_micros(us)
}

const CHUNK: usize = 4096;
const TICK_US: u64 = 50_000;
const PID_MASK: u16 = 0x1fff;
const PAYLOAD_START: usize = 4;
const GARBAGE: u8 = 0xa5;
const TICKS_PER_US: u64 = 27;
const MICROS: u64 = 1_000_000;
const BACKSTOP_WALL_US: Duration = Duration::from_millis(200);
const FLAP_WINDOW_US: u64 = 2_000_000;
const DEFAULT_START_LEAD_US: u64 = 1_800_000;
const START_LEADS_US: [u64; 2] = [1_800_000, 1_100_000];
const LEAD_TOLERANCE_PERCENT: i64 = 90;
const SKEWS_MS: [usize; 3] = [0, 500, 1_000];
const SKEW_SLACK_US: u64 = 300_000;
const ALL_HOLDS: [Hold; 3] = [Hold::Early, Hold::Backstop, Hold::Disabled];
const BOTH: [Declare; 2] = [Declare::Explicit, Declare::Default];

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Hold {
    Early,
    Backstop,
    Disabled,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Declare {
    Explicit,
    Default,
}

struct Capture {
    name: &'static str,
    path: &'static str,
    garbage_pid: Option<u16>,
    video_pid: u16,
    audio_pid: u16,
    skip_packets: usize,
}

const CAPTURES: &[Capture] = &[
    Capture {
        name: "rai-gulp",
        path: "ts/live-channels/rai-gulp-8-mb.ts",
        garbage_pid: Some(0x194),
        video_pid: 0xcc,
        audio_pid: 0x130,
        skip_packets: 0,
    },
    Capture {
        name: "rai-news-24",
        path: "ts/live-channels/rai-news-24-8-mb.ts",
        garbage_pid: None,
        video_pid: 0xcf,
        audio_pid: 0x133,
        skip_packets: 0,
    },
    Capture {
        name: "h264_aac_40s",
        path: "ts/h264-aac-40s.ts",
        garbage_pid: None,
        video_pid: 0x100,
        audio_pid: 0x101,
        skip_packets: 0,
    },
    Capture {
        name: "france2",
        path: "ts/france2.ts",
        garbage_pid: None,
        video_pid: 0x78,
        audio_pid: 0x82,
        skip_packets: 0,
    },
];

fn pid_of(p: &[u8]) -> u16 {
    (u16::from(p[1]) << 8 | u16::from(p[2])) & PID_MASK
}

fn delay_audio(bytes: &[u8], pid: u16, packets: usize) -> Vec<u8> {
    let all: Vec<&[u8]> = bytes.chunks(TS_PACKET).collect();
    let mut out: Vec<u8> = Vec::with_capacity(bytes.len());
    let mut held: std::collections::VecDeque<(usize, &[u8])> = Default::default();
    for (i, p) in all.iter().enumerate() {
        if pid_of(p) == pid {
            held.push_back((i + packets, p));
        } else {
            out.extend_from_slice(p);
        }
        while held.front().is_some_and(|(due, _)| *due <= i) {
            out.extend_from_slice(held.pop_front().unwrap().1);
        }
    }
    for (_, p) in held {
        out.extend_from_slice(p);
    }
    out
}

fn garbage(bytes: &[u8], pid: u16) -> Vec<u8> {
    let mut out = bytes.to_vec();
    for p in out.chunks_mut(TS_PACKET) {
        if pid_of(p) == pid {
            p[PAYLOAD_START..].fill(GARBAGE);
        }
    }
    out
}

fn config(hold: Hold, len: usize) -> Config {
    config_with_lead(hold, len, DEFAULT_START_LEAD_US)
}

fn config_with_lead(hold: Hold, len: usize, start_lead_us: u64) -> Config {
    let mut cfg = match hold {
        Hold::Early => test_harness::client::config(),
        Hold::Disabled => {
            let mut new_config = test_harness::client::config();
            new_config.tracks_hold = broadcast_client::TracksHold::Off;
            new_config
        }
        Hold::Backstop => {
            let mut new_config = test_harness::client::config();
            new_config.tracks_hold_quiet_input_bytes = len / 2;
            new_config.tracks_hold_max_input_bytes = len;
            new_config.tracks_hold = match new_config.tracks_hold {
                broadcast_client::TracksHold::Bounded { max_media, .. } => {
                    broadcast_client::TracksHold::Bounded {
                        max_media,
                        max_wall: BACKSTOP_WALL_US,
                    }
                }
                other => other,
            };
            new_config
        }
    };
    cfg.buffer.policy.initial = micros_as_duration(start_lead_us);
    cfg.start_pending_track_hard_cap = Duration::ZERO;
    cfg.record_buffer_inputs = true;
    cfg
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Transition {
    Start,
    Pause,
    Resume,
}

#[derive(Debug, Clone)]
pub struct Mark {
    pub at_us: u64,
    pub what: Transition,
    pub leads_ms: BTreeMap<u32, i64>,
}

#[derive(Debug, Default)]
pub struct Outcome {
    pub marks: Vec<Mark>,
    pub tracks_at_us: Option<u64>,
    pub first_sample_us: Option<u64>,
    pub rendered: Vec<u32>,
    pub awaiting_at_us: Vec<u64>,
    pub notices: Vec<(u64, StreamKind)>,
}

impl Outcome {
    pub fn start_us(&self) -> Option<u64> {
        self.marks
            .iter()
            .find(|m| m.what == Transition::Start)
            .map(|m| m.at_us)
    }

    pub fn flap_within(&self, window_us: u64) -> Option<&Mark> {
        let start = self.start_us()?;
        self.marks
            .iter()
            .find(|m| m.what == Transition::Pause && m.at_us <= start + window_us)
    }
}

struct Host {
    anchor_pos: u64,
    anchor_us: u64,
    paused_at: Option<u64>,
}

impl Host {
    fn position(&self, now: u64) -> Option<Clock27> {
        let at = self.paused_at.map_or(now, |p| p.max(self.anchor_us));
        Clock27::from_27mhz(self.anchor_pos + (at - self.anchor_us) * TICKS_PER_US).ok()
    }
}

#[derive(Clone, Copy)]
pub enum Stop {
    Never,
    AtStart,
    AfterFlapWindow,
}

pub fn run(bytes: &[u8], cfg: Config, declare: Declare) -> Outcome {
    run_until(bytes, cfg, declare, Stop::Never)
}

pub fn run_until(bytes: &[u8], cfg: Config, declare: Declare, stop: Stop) -> Outcome {
    let bps = bitrate_bps(bytes);
    let (mut s, c) = open_live(cfg);
    let mut out = Outcome::default();
    if declare == Declare::Explicit {
        let set = [TrackId::new(1), TrackId::new(2)];
        out.rendered = set.iter().map(|t| t.value()).collect();
        s.set_rendered_tracks(&set, ts(0));
    }
    let mut timescale: BTreeMap<u32, u32> = BTreeMap::new();
    let mut video: BTreeMap<u32, bool> = BTreeMap::new();
    let mut ends: BTreeMap<u32, u64> = BTreeMap::new();
    let mut host: Option<Host> = None;
    let mut wake: Option<u64> = None;
    let mut now = 0u64;

    let mut step = |s: &mut Session,
                    now: u64,
                    wake: &mut Option<u64>,
                    host: &mut Option<Host>,
                    out: &mut Outcome| {
        while let Some(a) = s.poll(ts(now)) {
            if let Action::WakeAt(t) = a {
                *wake = Some(t.as_nanos().div_ceil(1_000));
            }
        }
        while let Some(e) = s.next_event() {
            match e {
                Event::Tracks(v) => {
                    out.tracks_at_us.get_or_insert(now);
                    for t in &v {
                        timescale.insert(t.track_id.value(), t.timescale.get());
                        video.insert(t.track_id.value(), t.config.audio_sample_rate().is_none());
                    }
                }
                Event::Sample { track, sample, .. } => {
                    out.first_sample_us.get_or_insert(now);
                    if let (Some(pts), Some(&ts)) = (
                        sample.timing.and_then(|t| t.pts()),
                        timescale.get(&track.value()),
                    ) {
                        let end = (i128::from(pts)
                            + i128::from(sample.timing.and_then(|t| t.duration()).unwrap_or(0)))
                            * 27_000_000
                            / i128::from(ts);
                        let end = u64::try_from(end.max(0)).unwrap_or(0);
                        let e = ends.entry(track.value()).or_insert(0);
                        *e = (*e).max(end);
                    }
                }
                Event::Status(Status::AwaitingTracks) => out.awaiting_at_us.push(now),
                Event::Error {
                    kind: ErrorKind::PendingTrackUnresolved { kind },
                    fatal,
                } => {
                    assert!(!fatal, "the pending-track notice is non-fatal");
                    out.notices.push((now, kind));
                }
                Event::Buffer(b) => {
                    let (what, pos) = match &b {
                        BufferEvent::Start { at_27mhz } => (Transition::Start, *at_27mhz),
                        BufferEvent::Pause { hold_at_27mhz, .. } => {
                            (Transition::Pause, *hold_at_27mhz)
                        }
                        BufferEvent::Resume { at_27mhz } => (Transition::Resume, *at_27mhz),
                        _ => continue,
                    };
                    let rendered: Vec<u32> = if out.rendered.is_empty() {
                        let (v_id, a_id) = s.default_rendered_tracks();
                        v_id.into_iter().chain(a_id).map(|t| t.value()).collect()
                    } else {
                        out.rendered.clone()
                    };
                    let leads_ms = rendered
                        .iter()
                        .filter_map(|t| {
                            ends.get(t)
                                .map(|&e| (*t, (i128::from(e) - i128::from(pos)) as i64 / 27_000))
                        })
                        .collect();
                    out.marks.push(Mark {
                        at_us: now,
                        what: what.clone(),
                        leads_ms,
                    });
                    match what {
                        Transition::Pause => {
                            if let Some(h) = host.as_mut() {
                                h.paused_at = Some(now);
                            }
                        }
                        _ => {
                            *host = Some(Host {
                                anchor_pos: pos,
                                anchor_us: now,
                                paused_at: None,
                            });
                        }
                    }
                }
                _ => {}
            }
        }
    };

    let mut chunks = bytes.chunks(CHUNK).peekable();
    let mut next_chunk_at = chunks
        .peek()
        .map_or(0, |f| f.len() as u64 * 8 * MICROS / bps);
    let mut next_tick = TICK_US;
    while chunks.peek().is_some() {
        let settled = match (stop, out.start_us()) {
            (Stop::AtStart, Some(_)) => true,
            (Stop::AfterFlapWindow, Some(start)) => now > start + FLAP_WINDOW_US,
            _ => false,
        };
        if settled {
            break;
        }
        let w = wake.unwrap_or(u64::MAX);
        let t = next_chunk_at.min(next_tick).min(w);
        now = now.max(t);
        if t == w && w <= next_chunk_at && w <= next_tick {
            wake = None;
            step(&mut s, now, &mut wake, &mut host, &mut out);
        } else if t == next_tick && next_tick <= next_chunk_at {
            s.on_playback_position(host.as_ref().and_then(|h| h.position(now)), ts(now));
            step(&mut s, now, &mut wake, &mut host, &mut out);
            next_tick += TICK_US;
        } else {
            let part = chunks.next().unwrap();
            s.on_data(c, part, ts(now));
            step(&mut s, now, &mut wake, &mut host, &mut out);
            if let Some(n) = chunks.peek() {
                next_chunk_at = now + n.len() as u64 * 8 * MICROS / bps;
            }
        }
    }
    #[cfg(feature = "test-seams")]
    if std::env::var("DUMP").is_ok() {
        for l in s
            .buffer_input_log()
            .iter()
            .filter(|l| !matches!(l, buffering_runtime::input_log::Input::Chunk { .. }))
            .filter(|l| !matches!(l, buffering_runtime::input_log::Input::Tick { .. }))
            .take(60)
        {
            eprintln!("{l:?}");
        }
    }
    out
}

const CC_MASK: u8 = 0x0f;
const HAS_PAYLOAD: u8 = 0x10;
const NULL_PID: u16 = 0x1fff;

fn continuous(mut b: Vec<u8>) -> Vec<u8> {
    let mut next: BTreeMap<u16, u8> = BTreeMap::new();
    for p in b.chunks_mut(TS_PACKET) {
        let pid = pid_of(p);
        if pid == NULL_PID || p[3] & HAS_PAYLOAD == 0 {
            continue;
        }
        let cc = next.entry(pid).or_insert(p[3] & CC_MASK);
        p[3] = p[3] & !CC_MASK | *cc;
        *cc = (*cc + 1) & CC_MASK;
    }
    b
}

fn trimmed(b: Vec<u8>, c: &Capture) -> Vec<u8> {
    let b = continuous(b);
    if c.skip_packets == 0 {
        return b;
    }
    let psi = b
        .chunks(TS_PACKET)
        .position(|p| pid_of(p) == c.video_pid)
        .unwrap();
    let mut out = b[..psi * TS_PACKET].to_vec();
    out.extend_from_slice(&b[c.skip_packets * TS_PACKET..]);
    out
}

fn bytes_for(c: &Capture, hold: Hold) -> Option<Vec<u8>> {
    let b = trimmed(test_fixtures::require_bytes(c.path, "start_gate")?, c);
    let _ = hold;
    Some(b)
}

const MIN_CAPTURE_US: u64 = 8_000_000;

fn long_enough(b: &[u8]) -> bool {
    b.len() as u64 * 8 * MICROS / bitrate_bps(b) >= MIN_CAPTURE_US
}

fn skewed_set(c: &Capture) -> Option<BTreeMap<usize, Vec<u8>>> {
    let b = bytes_for(c, Hold::Early)?;
    let per_s = (bitrate_bps(&b) / 8 / TS_PACKET as u64) as usize;
    Some(
        SKEWS_MS
            .iter()
            .map(|&skew| (skew, delay_audio(&b, c.audio_pid, per_s * skew / 1000)))
            .collect(),
    )
}

fn describe(c: &Capture, hold: Hold, declare: Declare, skew_ms: usize, o: &Outcome) -> String {
    format!(
        "{} {hold:?} {declare:?} skew {skew_ms} ms: start {:?} marks {:?}",
        c.name,
        o.start_us(),
        o.marks
            .iter()
            .take(3)
            .map(|m| (m.at_us, &m.what, &m.leads_ms))
            .collect::<Vec<_>>()
    )
}

#[test]
fn start_never_precedes_a_rendered_track_that_trails_the_video() {
    let mut ran = 0;
    for c in CAPTURES {
        let Some(set) = skewed_set(c) else {
            continue;
        };
        for (&skew, b) in &set {
            for (hold, lead_us) in ALL_HOLDS
                .into_iter()
                .flat_map(|h| START_LEADS_US.map(|l| (h, l)))
            {
                for declare in BOTH {
                    let o = run_until(
                        b,
                        config_with_lead(hold, b.len(), lead_us),
                        declare,
                        Stop::AfterFlapWindow,
                    );
                    let why = format!(
                        "lead {lead_us} us: {}",
                        describe(c, hold, declare, skew, &o)
                    );
                    let Some(start) = o.marks.iter().find(|m| m.what == Transition::Start) else {
                        continue;
                    };
                    ran += 1;
                    assert_eq!(start.leads_ms.len(), 2, "audio and video both led: {why}");
                    for (track, lead) in &start.leads_ms {
                        assert!(
                            *lead >= lead_us as i64 / 1_000 * LEAD_TOLERANCE_PERCENT / 100,
                            "track {track} had only {lead} ms at Start: {why}"
                        );
                    }
                    assert!(
                        o.flap_within(FLAP_WINDOW_US).is_none(),
                        "Start then Pause: {why}"
                    );
                }
            }
        }
    }
    assert!(ran > 0, "no capture reached Start");
}

#[test]
fn start_latency_grows_by_no_more_than_the_audio_skew() {
    for c in CAPTURES {
        let Some(set) = skewed_set(c) else {
            continue;
        };
        let base = &set[&0];
        if !long_enough(base) {
            continue;
        }
        for (hold, lead_us) in ALL_HOLDS
            .into_iter()
            .flat_map(|h| START_LEADS_US.map(|l| (h, l)))
        {
            let start_of = |b: &[u8], declare| {
                run_until(
                    b,
                    config_with_lead(hold, b.len(), lead_us),
                    declare,
                    Stop::AtStart,
                )
            };
            let Some(base_start) = start_of(base, Declare::Default).start_us() else {
                continue;
            };
            for (&skew, b) in &set {
                for declare in BOTH {
                    if skew == 0 && declare == Declare::Default {
                        continue;
                    }
                    let o = start_of(b, declare);
                    let start = o.start_us().unwrap_or(u64::MAX);
                    let allowed = base_start + skew as u64 * 1_000 + SKEW_SLACK_US;
                    assert!(
                        start <= allowed,
                        "{}: start {start} us, no-skew start {base_start} us + skew {skew} ms: {}",
                        c.name,
                        describe(c, hold, declare, skew, &o)
                    );
                }
            }
        }
    }
}

#[test]
fn a_declared_audio_pid_that_never_sends_does_not_block_start_for_long() {
    for c in CAPTURES {
        let Some(b0) = bytes_for(c, Hold::Early) else {
            continue;
        };
        let b: Vec<u8> = b0
            .chunks(TS_PACKET)
            .filter(|p| pid_of(p) != c.audio_pid)
            .flatten()
            .copied()
            .collect();
        for hold in ALL_HOLDS {
            let declare = Declare::Default;
            let o = run(&b, config(hold, b.len()), declare);
            let why = describe(c, hold, declare, 0, &o);
            let start = o
                .start_us()
                .unwrap_or_else(|| panic!("never started: {why}"));
            let first = o.first_sample_us.unwrap();
            assert!(
                start <= first + START_BOUND_US,
                "start {start} us is more than {START_BOUND_US} us after first media {first}: {why}"
            );
            assert!(o.flap_within(FLAP_WINDOW_US).is_none(), "{why}");
        }
    }
}

const START_BOUND_US: u64 = 4_000_000;

#[test]
fn start_waits_for_audio_when_an_unresolvable_pid_is_in_the_mux() {
    let c = &CAPTURES[0];
    let Some(b0) = bytes_for(c, Hold::Early) else {
        return;
    };
    let per_s = (bitrate_bps(&b0) / 8 / TS_PACKET as u64) as usize;
    let b = garbage(
        &delay_audio(&b0, c.audio_pid, per_s * 500 / 1000),
        c.garbage_pid.unwrap(),
    );
    for lead_us in START_LEADS_US {
        for declare in BOTH {
            let mut cfg = config_with_lead(Hold::Early, b.len(), lead_us);
            cfg.tracks_hold_quiet_input_bytes = b.len() / 2;
            cfg.tracks_hold_max_input_bytes = b.len();
            let o = run(&b, cfg, declare);
            let why = format!(
                "lead {lead_us} us: {}",
                describe(c, Hold::Early, declare, 500, &o)
            );
            let start = o
                .marks
                .iter()
                .find(|m| m.what == Transition::Start)
                .expect(&why);
            assert_eq!(start.leads_ms.len(), 2, "{why}");
            assert!(o.flap_within(FLAP_WINDOW_US).is_none(), "{why}");
        }
    }
}

const NO_WAIT_US: Duration = Duration::ZERO;
const SHORT_WAIT_US: Duration = Duration::from_millis(500);
const FLAP_LEAD_US: u64 = 1_100_000;
const FLAP_SKEW_MS: usize = 500;
const LONG_SKEW_MS: usize = 1_000;
const DEFAULT_WAIT_US: Duration = Duration::from_millis(1_500);

fn cfg_wait(len: usize, lead_us: u64, wait_us: Duration) -> Config {
    let mut cfg = config_with_lead(Hold::Early, len, lead_us);
    cfg.tracks_hold_quiet_input_bytes = len / 2;
    cfg.tracks_hold_max_input_bytes = len;
    cfg.start_pending_track_wait = wait_us;
    cfg.start_pending_track_hard_cap = Duration::ZERO;
    cfg
}

fn gulp_with_unresolvable_pid(skew_ms: usize) -> Option<Vec<u8>> {
    let c = &CAPTURES[0];
    let b = bytes_for(c, Hold::Early)?;
    let per_s = (bitrate_bps(&b) / 8 / TS_PACKET as u64) as usize;
    Some(garbage(
        &delay_audio(&b, c.audio_pid, per_s * skew_ms / 1000),
        c.garbage_pid.unwrap(),
    ))
}

#[test]
fn the_default_wait_is_the_documented_one() {
    assert_eq!(
        test_harness::client::config().start_pending_track_wait,
        Duration::from_millis(1_500)
    );
}

#[test]
fn no_wait_starts_on_video_alone_and_brings_back_the_flap() {
    let Some(b) = gulp_with_unresolvable_pid(FLAP_SKEW_MS) else {
        return;
    };
    for declare in BOTH {
        let o = run(&b, cfg_wait(b.len(), FLAP_LEAD_US, NO_WAIT_US), declare);
        let why = describe(&CAPTURES[0], Hold::Early, declare, FLAP_SKEW_MS, &o);
        let start = o.marks.iter().find(|m| m.what == Transition::Start);
        assert_eq!(start.map(|m| m.leads_ms.len()), Some(1), "{why}");
        assert!(o.flap_within(FLAP_WINDOW_US).is_some(), "{why}");
        let waiting = run(
            &b,
            cfg_wait(b.len(), FLAP_LEAD_US, DEFAULT_WAIT_US),
            declare,
        );
        assert!(waiting.start_us() > o.start_us(), "{why}");
        assert!(waiting.flap_within(FLAP_WINDOW_US).is_none(), "{why}");
    }
}

#[test]
fn an_intermediate_wait_changes_start_between_the_extremes() {
    let Some(b) = gulp_with_unresolvable_pid(LONG_SKEW_MS) else {
        return;
    };
    for declare in BOTH {
        let at = |wait| run(&b, cfg_wait(b.len(), FLAP_LEAD_US, wait), declare);
        let (none, short, full) = (at(NO_WAIT_US), at(SHORT_WAIT_US), at(DEFAULT_WAIT_US));
        let why = describe(&CAPTURES[0], Hold::Early, declare, LONG_SKEW_MS, &short);
        let (n, s, f) = (
            none.start_us().expect(&why),
            short.start_us().expect(&why),
            full.start_us().expect(&why),
        );
        assert!(n < s && s < f, "{why}: {n} {s} {f}");
        assert!(
            s - n <= instant_micros(SHORT_WAIT_US) + TICK_US,
            "{why}: {n} {s}"
        );
        assert!(none.flap_within(FLAP_WINDOW_US).is_some(), "{why}");
        assert!(
            short.flap_within(FLAP_WINDOW_US).is_some(),
            "a 500 ms cap is too short for 1000 ms of skew: {why}"
        );
        assert!(full.flap_within(FLAP_WINDOW_US).is_none(), "{why}");
    }
}

#[test]
fn a_short_wait_avoids_the_flap_when_the_skew_is_small() {
    let Some(b) = gulp_with_unresolvable_pid(FLAP_SKEW_MS) else {
        return;
    };
    for declare in BOTH {
        let at = |wait| run(&b, cfg_wait(b.len(), FLAP_LEAD_US, wait), declare);
        let (none, short, full) = (at(NO_WAIT_US), at(SHORT_WAIT_US), at(DEFAULT_WAIT_US));
        let why = describe(&CAPTURES[0], Hold::Early, declare, FLAP_SKEW_MS, &short);
        assert!(none.flap_within(FLAP_WINDOW_US).is_some(), "{why}");
        assert!(short.flap_within(FLAP_WINDOW_US).is_none(), "{why}");
        assert_eq!(short.start_us(), full.start_us(), "{why}");
    }
}

#[test]
fn the_extreme_waits_validate_and_run() {
    let Some(b) = gulp_with_unresolvable_pid(FLAP_SKEW_MS) else {
        return;
    };
    for wait in [NO_WAIT_US, Duration::MAX] {
        let o = run(&b, cfg_wait(b.len(), FLAP_LEAD_US, wait), Declare::Default);
        assert!(o.start_us().is_some(), "wait {wait:?}");
    }
}

const CAP_US: Duration = Duration::from_secs(4);
const AFTER_CAP_BOUND_US: u64 = 700_000;
const LATE_AUDIO_SKEWS_MS: [usize; 2] = [2_000, 3_000];
const BEYOND_CAP_SKEW_MS: usize = 5_000;
const LONG_WAIT_US: Duration = Duration::from_secs(6);
const AFTER_WAIT_BOUND_US: u64 = 800_000;

fn gulp_skewed(skew_ms: usize) -> Option<Vec<u8>> {
    let c = &CAPTURES[0];
    let b = bytes_for(c, Hold::Early)?;
    let per_s = (bitrate_bps(&b) / 8 / TS_PACKET as u64) as usize;
    Some(delay_audio(&b, c.audio_pid, per_s * skew_ms / 1000))
}

fn gulp_without_audio() -> Option<Vec<u8>> {
    let c = &CAPTURES[0];
    let b = bytes_for(c, Hold::Early)?;
    Some(
        b.chunks(TS_PACKET)
            .filter(|p| pid_of(p) != c.audio_pid)
            .flatten()
            .copied()
            .collect(),
    )
}

#[test]
fn the_default_hard_cap_is_the_documented_one() {
    assert_eq!(
        test_harness::client::config().start_pending_track_hard_cap,
        CAP_US
    );
}

#[test]
fn audio_resolving_within_the_hard_cap_gives_one_start_with_both_tracks_and_no_flap() {
    for skew in LATE_AUDIO_SKEWS_MS {
        let Some(b) = gulp_skewed(skew) else {
            return;
        };
        for declare in BOTH {
            let o = run(&b, test_harness::client::config(), declare);
            let why = describe(&CAPTURES[0], Hold::Early, declare, skew, &o);
            let starts = o
                .marks
                .iter()
                .filter(|m| m.what == Transition::Start)
                .count();
            assert_eq!(starts, 1, "{why}");
            let start = o.marks.iter().find(|m| m.what == Transition::Start);
            assert_eq!(start.map(|m| m.leads_ms.len()), Some(2), "{why}");
            assert!(o.flap_within(FLAP_WINDOW_US).is_none(), "{why}");
            assert!(o.notices.is_empty(), "{why}");
        }
    }
}

#[test]
fn audio_beyond_the_hard_cap_starts_on_video_at_the_cap_and_reports_it_once() {
    let Some(b) = gulp_skewed(BEYOND_CAP_SKEW_MS) else {
        return;
    };
    for declare in BOTH {
        let o = run(&b, test_harness::client::config(), declare);
        let why = describe(&CAPTURES[0], Hold::Early, declare, BEYOND_CAP_SKEW_MS, &o);
        let first = o.first_sample_us.expect(&why);
        let start = o.marks.iter().find(|m| m.what == Transition::Start);
        let at = start.expect(&why).at_us;
        assert_eq!(start.unwrap().leads_ms.len(), 1, "video alone: {why}");
        assert!(
            at >= first + instant_micros(CAP_US) - AFTER_CAP_BOUND_US,
            "{at}: {why}"
        );
        assert!(
            at <= first + instant_micros(CAP_US) + AFTER_CAP_BOUND_US,
            "{at}: {why}"
        );
        assert_eq!(o.notices.len(), 1, "{why}");
        assert_eq!(o.notices[0].1, StreamKind::Audio, "{why}");
        assert!(o.notices[0].0 <= at, "notice precedes the Start: {why}");
        assert!(o.flap_within(FLAP_WINDOW_US).is_some(), "{why}");
    }
}

#[test]
fn a_declared_audio_that_never_arrives_starts_at_the_cap_and_reports_it_once() {
    let Some(b) = gulp_without_audio() else {
        return;
    };
    for declare in BOTH {
        let o = run(&b, test_harness::client::config(), declare);
        let why = describe(&CAPTURES[0], Hold::Early, declare, 0, &o);
        let first = o.first_sample_us.expect(&why);
        let at = o.start_us().expect(&why);
        assert!(
            at <= first + instant_micros(CAP_US) + AFTER_CAP_BOUND_US,
            "{at}: {why}"
        );
        assert_eq!(o.notices.len(), 1, "{why}");
        assert_eq!(o.notices[0].1, StreamKind::Audio, "{why}");
        assert!(o.flap_within(FLAP_WINDOW_US).is_none(), "{why}");
    }
}

#[test]
fn a_pending_declaration_does_not_expect_a_kind_that_is_not_missing() {
    let bytes = test_fixtures::read("ts/h264-aac.ts");
    let (mut s, c) = open_live(test_harness::client::config());
    for chunk in bytes.chunks(4096) {
        s.on_data(c, chunk, ts(0));
    }
    while s.next_event().is_some() {}
    while s.poll(ts(0)).is_some() {}
    s.set_rendered_tracks(&[TrackId::new(999)], ts(1));
    let mut events = Vec::new();
    while let Some(e) = s.next_event() {
        events.push(e);
    }
    assert!(
        !events
            .iter()
            .any(|e| matches!(e, Event::Status(Status::AwaitingTracks))),
        "nothing is missing, so the pending declaration awaits nothing: {events:?}"
    );
}

#[test]
fn a_zero_hard_cap_reproduces_the_wait_alone() {
    let Some(b) = gulp_without_audio() else {
        return;
    };
    let mut capped_off = test_harness::client::config();
    capped_off.start_pending_track_hard_cap = Duration::ZERO;
    let off = run(&b, capped_off, Declare::Default);
    let on = run(&b, test_harness::client::config(), Declare::Default);
    let first = off.first_sample_us.expect("media");
    let off_at = off.start_us().expect("started without cap");
    let on_at = on.start_us().expect("started with cap");
    assert!(
        off_at <= first + instant_micros(DEFAULT_WAIT_US) + AFTER_CAP_BOUND_US,
        "{off_at}"
    );
    assert!(
        on_at >= off_at + (instant_micros(CAP_US) - instant_micros(DEFAULT_WAIT_US)) / 2,
        "{off_at} {on_at}"
    );
    assert_eq!(off.notices.len(), 1);
}

#[test]
fn awaiting_tracks_is_emitted_once_per_hold_and_not_without_one() {
    let Some(zero) = gulp_skewed(0) else {
        return;
    };
    let late = gulp_skewed(LATE_AUDIO_SKEWS_MS[0]).unwrap();
    let never = gulp_without_audio().unwrap();
    for declare in BOTH {
        let o = run(&zero, test_harness::client::config(), declare);
        assert!(
            o.awaiting_at_us.is_empty(),
            "audio resolved before the first media: {:?}",
            o.awaiting_at_us
        );
        assert!(o.notices.is_empty());
        for b in [&late, &never] {
            let o = run(b, test_harness::client::config(), declare);
            assert_eq!(o.awaiting_at_us.len(), 1, "{:?}", o.awaiting_at_us);
            let start = o.start_us().expect("started");
            assert!(o.awaiting_at_us[0] <= start);
        }
    }
}

#[test]
fn a_long_wait_is_not_cut_short_by_the_controller_silence_timeout() {
    let Some(b) = gulp_without_audio() else {
        return;
    };
    let silence = test_harness::client::config().buffer.track_silence_timeout;
    assert!(silence < LONG_WAIT_US, "{}", silence.as_micros());
    let o = run(
        &b,
        cfg_wait(b.len(), FLAP_LEAD_US, LONG_WAIT_US),
        Declare::Default,
    );
    let first = o.first_sample_us.expect("media");
    let at = o.start_us().expect("started");
    assert!(
        at >= first + instant_micros(LONG_WAIT_US),
        "start {at} us, first {first} us"
    );
    assert!(
        at <= first + instant_micros(LONG_WAIT_US) + AFTER_WAIT_BOUND_US,
        "start {at} us"
    );
}
