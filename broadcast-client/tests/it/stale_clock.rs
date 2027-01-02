//! What stale, corrupt and stopped clocks do to playout through a real session
//! (#5215): a 40 s capture paced by its own PCR, the renderer obeying every
//! buffer event, all time injected.
use std::time::Duration;

use broadcast_client::{Action, BufferEvent, Config, Event, PauseReason, Session};
use broadcast_common::clock33::{Clock27, PCR_HZ};
use broadcast_core::stage::Instant;
use buffering_runtime::BufferController;
use buffering_runtime::input_log::Input;
use mpeg_ts::ts::TsPacket;
use url::Url;

use crate::support::ts_content_type;
use crate::support::ts_pmt;
use crate::support::ts_shift::{PACKET, Shift, packet_has_pcr, packet_pid, shift_pes};

const FIXTURE: &str = "ts/h264-aac-40s.ts";
const CHUNK_PACKETS: usize = 7;
const TICK_US: u64 = 50_000;
const SEC: u64 = 1_000_000;
const HOUR_90K: i64 = 3_600 * 90_000;
const PCR_FLAG: u8 = 0x10;
const PCR_FIELD: std::ops::Range<usize> = 6..12;

fn at(us: u64) -> Instant {
    Instant::from_micros(us)
}

fn pcr_of(p: &[u8]) -> Option<u64> {
    let packet = TsPacket::parse(p).ok()?;
    let pcr = packet.adaptation_field()?.ok()?.pcr?;
    Some(pcr.to_clock27().ok()?.ticks())
}

/// Shift the PCR of one packet by whole 90 kHz ticks.
fn shift_pcr(p: &mut [u8], ticks: i64) {
    let base = p[PCR_FIELD][..5]
        .iter()
        .fold(0i64, |v, b| (v << 8) | i64::from(*b));
    let low = base & 0x7f;
    let moved = ((base >> 7) + ticks).rem_euclid(1 << 33);
    let packed = (moved << 7) | low;
    for (i, b) in p[PCR_FIELD][..5].iter_mut().enumerate() {
        *b = (packed >> (8 * (4 - i))) as u8;
    }
}

pub struct Capture {
    pub bytes: Vec<u8>,
    /// Arrival of every packet: its place between the PCRs of the capture.
    pub due: Vec<u64>,
}

impl Capture {
    pub fn load() -> Self {
        let bytes = test_fixtures::read(FIXTURE);
        let marks: Vec<(usize, u64)> = bytes
            .chunks_exact(PACKET)
            .enumerate()
            .filter_map(|(i, p)| pcr_of(p).map(|v| (i, v)))
            .collect();
        let base = marks[0].1;
        let us = |v: u64| (v - base) * SEC / PCR_HZ;
        let due = (0..bytes.len() / PACKET)
            .map(|i| {
                let after = marks.partition_point(|m| m.0 <= i);
                match (after.checked_sub(1).map(|k| marks[k]), marks.get(after)) {
                    (Some((a, pa)), Some(&(b, pb))) => {
                        us(pa) + (us(pb) - us(pa)) * (i - a) as u64 / (b - a) as u64
                    }
                    (Some((_, pa)), None) => us(pa),
                    (None, _) => 0,
                }
            })
            .collect();
        Self { bytes, due }
    }

    pub fn packet_at(&self, us: u64) -> usize {
        self.due.partition_point(|d| *d < us)
    }

    pub fn edit(&mut self, from: usize, mut f: impl FnMut(usize, &mut [u8])) {
        for (i, p) in self.bytes.chunks_exact_mut(PACKET).enumerate().skip(from) {
            f(i, p);
        }
    }

    pub fn shift_pcrs(&mut self, from: usize, ticks: i64) {
        self.edit(from, |_, p| {
            if packet_has_pcr(p) {
                shift_pcr(p, ticks);
            }
        });
    }

    /// Shift the PES of `kind` in the packets `[from, to)`.
    pub fn shift_media(&mut self, from: usize, to: usize, ticks: i64, kind: Shift) {
        let tail = self.bytes.split_off(to * PACKET);
        self.bytes = shift_pes(&self.bytes, from, ticks, kind);
        self.bytes.extend(tail);
    }

    pub fn pes_start(&self, from: usize, kind: Shift) -> usize {
        (from..self.due.len())
            .find(|i| {
                let p = &self.bytes[i * PACKET..(i + 1) * PACKET];
                shift_pes(p, 0, 1, kind) != p
            })
            .expect("another PES")
    }
}

#[derive(Default)]
pub struct Outcome {
    pub starts: Vec<(u64, u64)>,
    pub pauses: Vec<(u64, PauseReason, Option<u32>)>,
    pub discontinuities: usize,
    pub discontinuity_times: Vec<u64>,
    pub paused_us: u64,
    pub playing: bool,
    pub log: Vec<Input>,
    pub target: Duration,
    pub tracks: Vec<(u32, bool)>,
    pub samples: Vec<(u32, i64)>,
}

pub fn play(capture: &Capture, config: Config, tail_us: u64) -> Outcome {
    play_reads(capture, config, tail_us, CHUNK_PACKETS)
}

/// `read` TS packets a call; a read arrives when its last packet does.
pub fn play_reads(capture: &Capture, config: Config, tail_us: u64, read: usize) -> Outcome {
    let packets = capture.due.len();
    let ends: Vec<usize> = (1..=packets.div_ceil(read))
        .map(|n| (n * read).min(packets))
        .collect();
    play_until(capture, config, tail_us, &ends)
}

/// One call for the packets up to each of `ends`.
pub fn play_until(capture: &Capture, config: Config, tail_us: u64, ends: &[usize]) -> Outcome {
    let mut config = config;
    config.record_buffer_inputs = true;
    config.max_recorded_buffer_inputs = usize::MAX;
    let url = Url::parse("http://example/live.ts").expect("a URL");
    let mut session = Session::open(url, config, at(0)).expect("the session opens");
    let Some(Action::HttpRequest { conn, .. }) = session.poll(at(0)) else {
        panic!("a request first");
    };
    session.on_response(conn, http::StatusCode::OK, &ts_content_type(), at(0));

    let mut out = Outcome::default();
    let mut clock: Option<(u64, u64)> = None;
    let mut held = None;
    let mut drain = |session: &mut Session, now: u64, clock: &mut Option<(u64, u64)>| {
        while let Some(e) = session.next_event() {
            match e {
                Event::Buffer(
                    BufferEvent::Start { at_27mhz } | BufferEvent::Resume { at_27mhz },
                ) => {
                    *clock = Some((at_27mhz, now));
                    out.starts.push((now, at_27mhz));
                }
                Event::Buffer(BufferEvent::Pause {
                    hold_at_27mhz,
                    reason,
                    starving_track,
                }) => {
                    *clock = None;
                    held = Some(hold_at_27mhz);
                    out.pauses.push((now, reason, starving_track));
                }
                Event::Discontinuity => {
                    out.discontinuities += 1;
                    out.discontinuity_times.push(now);
                }
                Event::Tracks(specs) => {
                    for spec in specs {
                        out.tracks.retain(|(id, _)| *id != spec.track_id.value());
                        out.tracks
                            .push((spec.track_id.value(), spec.config.is_video()));
                    }
                }
                Event::Sample { track, sample, .. } => out.samples.push((
                    track.value(),
                    sample.timing.and_then(|t| t.pts()).expect("a timed sample"),
                )),
                _ => {}
            }
        }
        if clock.is_none() { held } else { None }
    };
    let end = capture.due.last().expect("packets") + tail_us;
    let mut from = 0;
    let mut chunks = ends
        .iter()
        .map(|to| {
            let bytes = &capture.bytes[from * PACKET..to * PACKET];
            from = *to;
            (bytes, &capture.due[to - 1])
        })
        .peekable();
    let mut paused_us = 0;
    for now in (0..=end).step_by(TICK_US as usize) {
        while let Some((bytes, due)) = chunks.next_if(|(_, due)| **due <= now) {
            session.on_data(conn, bytes, at(*due));
            drain(&mut session, *due, &mut clock);
        }
        let hold = drain(&mut session, now, &mut clock);
        let position = clock
            .map(|(from, since)| from + (now - since) * PCR_HZ / SEC)
            .or(hold)
            .map(Clock27::from_27mhz_wrapping);
        session.on_playback_position(position, at(now));
        drain(&mut session, now, &mut clock);
        if clock.is_none() {
            paused_us += TICK_US;
        }
    }
    out.playing = clock.is_some();
    out.paused_us = paused_us;
    out.log = session.drain_buffer_inputs().collect();
    let mut replay = BufferController::new(
        session.buffer_input_log_config(),
        session.buffer_input_log_seed(),
    )
    .expect("the session's own configuration");
    for input in &out.log {
        input.apply(&mut replay);
    }
    out.target = replay.target();
    out
}

fn config() -> Config {
    test_harness::client::config()
}

fn without_jump_detector() -> Config {
    let mut config = config();
    config.timeline_jump = None;
    config
}

fn report(name: &str, o: &Outcome) {
    println!(
        "{name}: paused {} ms, playing {}, starts {:?}, pauses {:?}, discontinuities {}, target {:?}",
        o.paused_us / 1_000,
        o.playing,
        o.starts
            .iter()
            .map(|(t, p)| (t / 1_000, p / 27_000))
            .collect::<Vec<_>>(),
        o.pauses
            .iter()
            .map(|(t, r, k)| (t / 1_000, *r, *k))
            .collect::<Vec<_>>(),
        o.discontinuities,
        o.target,
    );
}

#[test]
fn a_restart_with_a_straggler_resumes() {
    for (name, config) in [
        ("default", config()),
        ("no detector", without_jump_detector()),
    ] {
        for stragglers in [false, true] {
            let mut c = Capture::load();
            let cut = c.packet_at(20 * SEC);
            let ticks = HOUR_90K;
            let end = c.due.len();
            c.shift_pcrs(cut, ticks);
            for kind in [Shift::Video, Shift::Audio] {
                let first = c.pes_start(cut, kind);
                let from = if stragglers {
                    c.pes_start(first + 1, kind)
                } else {
                    first
                };
                c.shift_media(from, end, ticks, kind);
            }
            let o = play(&c, config.clone(), 0);
            report(&format!("restart, {name}, stragglers {stragglers}"), &o);
            assert!(o.playing);
            let new_timeline = u64::try_from(ticks).expect("positive") * 300;
            let resumed = o.starts.last().expect("a start");
            assert!(resumed.1 > new_timeline, "on the new timeline: {resumed:?}");
            assert!(resumed.0 < 25 * SEC, "{resumed:?}");
        }
    }
}

#[test]
fn a_corrupt_first_pts_does_not_hold_the_start() {
    let clean = play(&Capture::load(), config(), 0);
    report("clean", &clean);
    for (name, config) in [
        ("default", config()),
        ("no detector", without_jump_detector()),
    ] {
        for kind in [Shift::Video, Shift::Audio] {
            let mut c = Capture::load();
            let first = c.pes_start(0, kind);
            c.shift_media(first, first + 1, HOUR_90K, kind);
            let o = play(&c, config.clone(), 0);
            let video = kind == Shift::Video;
            report(&format!("first PTS +1 h, {name}, video {video}"), &o);
            assert!(o.playing);
            let (started, _) = o.starts[0];
            assert!(started <= clean.starts[0].0 + 3 * SEC, "{started}");
        }
    }
}

#[test]
fn changing_the_audio_pid_every_second_keeps_playing() {
    const AUDIO_PIDS: std::ops::Range<u16> = 0x400..0x428;
    let mut c = Capture::load();
    let pmt = ts_pmt::find(&c.bytes).expect("a PMT");
    let audio = pmt.es[1].pid;
    let slot = |us: u64| AUDIO_PIDS.start + (us / SEC).min(39) as u16;
    let due = c.due.clone();
    c.edit(0, |i, p| {
        if packet_pid(p) == audio {
            let pid = slot(due[i]);
            p[1] = (p[1] & 0xe0) | (pid >> 8) as u8;
            p[2] = pid as u8;
        }
    });
    let packets = due.len() as f64;
    c.bytes = ts_pmt::rewrite(&c.bytes, &pmt, &|part| {
        let us = due[((part * packets) as usize).min(due.len() - 1)];
        let mut es = pmt.es.clone();
        es[1].pid = slot(us);
        Some((es, (us / SEC) as u8))
    });
    assert_eq!(c.bytes.len(), due.len() * PACKET);
    let o = play(&c, config(), 0);
    report("audio PID changes", &o);
    let removed = o
        .log
        .iter()
        .filter(|i| matches!(i, Input::Unregister { .. }))
        .count();
    assert!(removed > config().controller_config().max_tracks);
    assert!(o.playing);
}

/// Nothing arrives for 2.4 s from second 5 on; its backlog comes at once.
fn stalled(mut c: Capture) -> Capture {
    for d in &mut c.due {
        if (5 * SEC..7_400_000).contains(d) {
            *d = 7_400_000;
        }
    }
    c
}

#[test]
fn the_target_falls_after_the_pcrs_stop() {
    let mut fast = config();
    fast.buffer.jitter = fast
        .buffer
        .jitter
        .with_hold(Duration::from_secs(5))
        .with_decay(Duration::from_secs(5));
    let with = play(&stalled(Capture::load()), fast.clone(), 0);
    let mut c = Capture::load();
    let from = c.packet_at(9 * SEC);
    c.edit(from, |_, p| {
        if packet_has_pcr(p) {
            p[5] &= !PCR_FLAG;
            p[PCR_FIELD].fill(0xff);
        }
    });
    let without = play(&stalled(c), fast, 0);
    report("PCRs go on", &with);
    report("PCRs stop", &without);
    assert!(with.target < Duration::from_secs(1), "{:?}", with.target);
    assert!(without.target <= with.target, "{:?}", without.target);
    assert_eq!(without.pauses.len(), with.pauses.len());
}

#[test]
fn a_corrupt_pcr_costs_a_short_pause_and_no_more() {
    let mut c = Capture::load();
    for s in 10..30 {
        let from = c.packet_at(s * SEC);
        let mut done = false;
        c.edit(from, |_, p| {
            if !done && packet_has_pcr(p) {
                shift_pcr(p, 5 * 90_000);
                done = true;
            }
        });
    }
    let o = play(&c, config(), 0);
    report("20 corrupt PCRs", &o);
    assert!(o.playing);
    assert!(o.pauses.len() <= 20, "{:?}", o.pauses);
    for (pause, start) in o.pauses.iter().zip(&o.starts[1..]) {
        assert!(start.0 - pause.0 < SEC, "{pause:?} {start:?}");
    }
}

#[test]
fn a_far_audio_pts_does_not_hide_a_later_audio_starvation() {
    let run = |ticks: i64| {
        let mut c = Capture::load();
        let audio = ts_pmt::find(&c.bytes).expect("a PMT").es[1].pid;
        let bad = c.pes_start(c.packet_at(10 * SEC), Shift::Audio);
        c.shift_media(bad, bad + 1, ticks, Shift::Audio);
        let from = c.packet_at(20 * SEC);
        c.edit(from, |_, p| {
            if packet_pid(p) == audio {
                p[1] |= 0x1f;
                p[2] = 0xff;
            }
        });
        let o = play(&c, config(), 0);
        report(
            &format!("audio PTS {ticks} at 10 s, no audio from 20 s"),
            &o,
        );
        o
    };
    let clean = run(0);
    assert_eq!(clean.pauses.len(), 1, "{:?}", clean.pauses);
    assert!(clean.pauses[0].2.is_some(), "the audio track starves");
    for ticks in [HOUR_90K, 20 * 90_000, -HOUR_90K] {
        let o = run(ticks);
        assert!(
            o.pauses
                .iter()
                .any(|(t, _, track)| (20 * SEC..22 * SEC).contains(t) && track.is_some()),
            "{ticks}: {:?}",
            o.pauses
        );
    }
}

#[test]
fn a_stray_audio_pts_costs_no_playback() {
    let clean = play(&Capture::load(), config(), 0);
    for ticks in [
        90_000,
        -90_000,
        2 * 90_000,
        20 * 90_000,
        HOUR_90K,
        -HOUR_90K,
    ] {
        let mut c = Capture::load();
        let bad = c.pes_start(c.packet_at(10 * SEC), Shift::Audio);
        c.shift_media(bad, bad + 1, ticks, Shift::Audio);
        let o = play(&c, config(), 0);
        report(&format!("one audio PTS {ticks} off at 10 s"), &o);
        assert!(o.pauses.is_empty(), "{ticks}: {:?}", o.pauses);
        assert_eq!(o.paused_us, clean.paused_us, "{ticks}");
    }
}

#[test]
fn a_jump_of_the_audio_alone_is_acted_on_at_its_second_pes() {
    for ticks in [2 * 90_000, HOUR_90K, -HOUR_90K] {
        let mut c = Capture::load();
        let first = c.pes_start(c.packet_at(10 * SEC), Shift::Audio);
        let second = c.pes_start(first + 1, Shift::Audio);
        let third = c.pes_start(second + 1, Shift::Audio);
        let packets = c.due.len();
        c.shift_media(first, packets, ticks, Shift::Audio);
        let o = play(&c, config(), 0);
        report(&format!("audio {ticks} off from 10 s"), &o);
        let (paused, reason, _) = o.pauses[0];
        assert_eq!(reason, PauseReason::Discontinuity, "{ticks}");
        assert!(
            (c.due[second]..=c.due[third] + TICK_US).contains(&paused),
            "{ticks}: {paused}"
        );
    }
}

#[test]
fn a_stray_audio_pts_before_a_pes_without_one_costs_no_playback() {
    let mut c = Capture::load();
    let stray = c.pes_start(c.packet_at(10 * SEC), Shift::Audio);
    let unstamped = c.pes_start(stray + 1, Shift::Audio);
    c.shift_media(stray, stray + 1, 2 * 90_000, Shift::Audio);
    c.edit(unstamped, |i, p| {
        if i == unstamped {
            let pes = PACKET
                - TsPacket::parse(p)
                    .expect("a packet")
                    .payload
                    .expect("one")
                    .len();
            let fields = pes + 9..pes + 9 + usize::from(p[pes + 8]);
            p[pes + 7] &= 0x3f;
            p[fields].fill(0xff);
        }
    });
    let o = play(&c, config(), 0);
    report("a stray PTS, then a PES without one", &o);
    assert!(o.pauses.is_empty(), "{:?}", o.pauses);
}
