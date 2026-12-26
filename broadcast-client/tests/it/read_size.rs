//! The size of a read and the shape of the delivery through a real session
//! (#5245): one 40 s capture at several bit rates, delivered in bursts.
use broadcast_client::{Config, PauseReason, SourceKind};
use broadcast_core::Profile;

use crate::stale_clock::{Capture, Outcome, play_reads, play_until};
use crate::support::ts_pmt;
use crate::support::ts_shift::{PACKET, Shift, packet_has_pcr, packet_pid};

const SEC: u64 = 1_000_000;
const KB: usize = 1024;
const NULL_PID: u16 = 0x1fff;
const SYNC: u8 = 0x47;

fn null_packet() -> [u8; PACKET] {
    let mut p = [0xff; PACKET];
    p[..4].copy_from_slice(&[SYNC, (NULL_PID >> 8) as u8, NULL_PID as u8, 0x10]);
    p
}

/// The capture without its video, its PCRs kept.
fn audio_only() -> Capture {
    let mut c = Capture::load();
    let pmt = ts_pmt::find(&c.bytes).expect("a PMT");
    let video = pmt.es[0].pid;
    c.bytes = ts_pmt::rewrite(&c.bytes, &pmt, &|_| Some((vec![pmt.es[1].clone()], 1)));
    let mut kept = Capture {
        bytes: Vec::new(),
        due: Vec::new(),
    };
    for (p, due) in c.bytes.chunks_exact(PACKET).zip(&c.due) {
        let mut p = p.to_vec();
        if packet_pid(&p) == NULL_PID || (packet_pid(&p) == video && !packet_has_pcr(&p)) {
            continue;
        }
        if packet_pid(&p) == video {
            let used = 5 + usize::from(p[4]);
            p[1] &= !0x40;
            p[3] = 0x20 | (p[3] & 0x0f);
            p[4] = (PACKET - 5) as u8;
            p[used..].fill(0xff);
        }
        kept.bytes.extend(p);
        kept.due.push(*due);
    }
    kept
}

/// Null packets up to `bits` a second.
fn padded(c: Capture, bits: u64) -> Capture {
    let mut out = Capture {
        bytes: Vec::new(),
        due: Vec::new(),
    };
    for (p, due) in c.bytes.chunks_exact(PACKET).zip(&c.due) {
        while (out.bytes.len() as u64) * 8 * SEC < bits * due {
            out.bytes.extend(null_packet());
            out.due.push(*due);
        }
        out.bytes.extend(p);
        out.due.push(*due);
    }
    out
}

fn in_bursts(mut c: Capture, seconds: u64) -> Capture {
    if let Some(burst) = (seconds * SEC).checked_ilog2().map(|_| seconds * SEC) {
        for d in &mut c.due {
            *d = (*d / burst + 1) * burst;
        }
    }
    c
}

/// Reads of up to `read` packets that return what has arrived, never waiting for the next burst.
fn available(c: &Capture, read: usize) -> Vec<usize> {
    let mut ends = Vec::new();
    let mut from = 0;
    for i in 1..=c.due.len() {
        let gap = c.due.get(i).is_none_or(|next| next - c.due[i - 1] >= SEC);
        if gap || i - from == read {
            ends.push(i);
            from = i;
        }
    }
    ends
}

fn config(profile: Profile) -> Config {
    Config::for_profile(profile, SourceKind::TsHttp)
}

fn packets(kb: usize) -> usize {
    (kb * KB / PACKET).max(1)
}

/// The capture at its own rate (250 kbit/s), without video (180), and padded.
fn at_rate(kbit: u64) -> Capture {
    match kbit {
        180 => audio_only(),
        250 => Capture::load(),
        _ => padded(Capture::load(), kbit * 1_000),
    }
}

fn started(o: &Outcome) -> u64 {
    o.starts.first().map_or(u64::MAX, |s| s.0)
}

const START_FILL: u64 = 1_800_000;
const TICK: u64 = 50_000;

#[test]
fn bursts_play_whatever_the_size_of_a_read() {
    for kbit in [180, 250, 1_000, 3_000] {
        for burst in [2, 4, 6] {
            let c = in_bursts(at_rate(kbit), burst);
            let small = play_until(&c, config(Profile::Device), 0, &available(&c, packets(1)));
            assert!(small.playing, "{kbit} kbit/s, {burst} s");
            for kb in [4, 32, 256] {
                let case = format!("{kbit} kbit/s, bursts of {burst} s, reads of {kb} KB");
                let o = play_until(&c, config(Profile::Device), 0, &available(&c, packets(kb)));
                assert!(o.playing, "{case}");
                assert!(
                    o.pauses.len() <= small.pauses.len(),
                    "{case}: {:?}",
                    o.pauses
                );
                let late = started(&o).saturating_sub(started(&small));
                assert!(late <= burst * SEC + TICK, "{case}: {late} us later");
                let waits = play_reads(&c, config(Profile::Device), 0, packets(kb));
                assert!(waits.playing, "{case}, each read waits until it is full");
            }
        }
    }
}

#[test]
fn every_preset_plays_bursts_in_large_reads() {
    let c = in_bursts(Capture::load(), 6);
    for profile in [
        Profile::Embedded,
        Profile::Device,
        Profile::Server,
        Profile::Headend,
    ] {
        let o = play_reads(&c, config(profile), 0, packets(32));
        assert!(o.playing, "{profile:?}");
        assert!(started(&o) <= 6 * SEC + START_FILL + TICK, "{profile:?}");
    }
}

#[test]
fn a_steady_stream_plays_the_same_in_any_read_that_is_short_in_time() {
    let c = at_rate(3_000);
    let small = play_reads(&c, config(Profile::Device), 0, packets(1));
    for kb in [4, 32] {
        let o = play_reads(&c, config(Profile::Device), 0, packets(kb));
        assert!(o.pauses.is_empty() && small.pauses.is_empty());
        assert!(started(&o).abs_diff(started(&small)) <= 200_000, "{kb} KB");
        assert_eq!(o.starts[0].1, small.starts[0].1, "{kb} KB");
    }
}

#[test]
fn pcrs_two_seconds_apart_play_in_bursts() {
    for burst in [2, 4, 6] {
        let mut c = Capture::load();
        let due = c.due.clone();
        let mut next = 0;
        c.edit(0, |i, p| {
            if !packet_has_pcr(p) {
                return;
            }
            if due[i] >= next {
                next = due[i] + 2 * SEC;
            } else {
                p[5] &= !0x10;
                p[6..12].fill(0xff);
            }
        });
        let c = in_bursts(c, burst);
        for kb in [1, 32] {
            let o = play_until(&c, config(Profile::Device), 0, &available(&c, packets(kb)));
            let case = format!("bursts of {burst} s, reads of {kb} KB");
            assert!(o.playing, "{case}: {:?}", o.pauses);
            assert!(o.paused_us < 20 * SEC, "{case}: {} us", o.paused_us);
        }
    }
}

#[test]
fn the_first_read_of_an_audio_only_stream_is_not_skipped() {
    let c = audio_only();
    let small = play_reads(&c, config(Profile::Device), 0, packets(1));
    for kb in [4, 32] {
        let o = play_reads(&c, config(Profile::Device), 0, packets(kb));
        assert_eq!(o.starts[0].1, small.starts[0].1, "{kb} KB");
    }
}

#[test]
fn a_restart_inside_a_large_read_is_recognised() {
    const HOUR_90K: i64 = 3_600 * 90_000;
    for at in [500_000, 20 * SEC] {
        for kb in [1, 32] {
            let mut c = at_rate(3_000);
            let cut = c.packet_at(at);
            let end = c.due.len();
            c.shift_pcrs(cut, HOUR_90K);
            for kind in [Shift::Video, Shift::Audio] {
                let from = c.pes_start(cut, kind);
                c.shift_media(from, end, HOUR_90K, kind);
            }
            let o = play_reads(&c, config(Profile::Device), 0, packets(kb));
            let case = format!("at {at} us, reads of {kb} KB: {:?}", o.starts);
            assert!(o.playing, "{case}");
            let new = u64::try_from(HOUR_90K).expect("positive") * 300;
            let (resumed, position) = *o.starts.last().expect("a start");
            assert!(position > new, "{case}");
            assert!(resumed <= at + 4 * SEC, "{case}");
            assert!(o.pauses.len() <= 1, "{case}: {:?}", o.pauses);
            for (paused, reason, _) in &o.pauses {
                assert_eq!(*reason, PauseReason::Discontinuity, "{case}");
                assert!(*paused <= at + 300_000, "{case}: {paused}");
            }
        }
    }
}
