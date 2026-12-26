//! The size of a read and the shape of the delivery through a real session
//! (#5245): one 40 s capture at several bit rates, delivered in bursts.
use broadcast_client::{Config, SourceKind};
use broadcast_core::Profile;

use crate::stale_clock::{Capture, Outcome, play_reads};
use crate::support::ts_pmt;
use crate::support::ts_shift::{PACKET, packet_has_pcr, packet_pid};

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

fn line(o: &Outcome) -> String {
    format!(
        "start {:>5} pauses {:>2} paused {:>5} {}",
        o.starts.first().map_or(-1, |s| (s.0 / 1_000) as i64),
        o.pauses.len(),
        o.paused_us / 1_000,
        if o.playing { "" } else { "NOT PLAYING" }
    )
}

#[test]
fn table() {
    let rates = [(64, true), (0, false), (1_000, false), (8_000, false)];
    for (kbit, audio) in rates {
        for burst in [0, 2, 4, 6] {
            let base = if audio { audio_only() } else { Capture::load() };
            let c = in_bursts(padded(base, kbit * 1_000), burst);
            let rate = c.bytes.len() as u64 * 8 / 40_000;
            for profile in [
                Profile::Embedded,
                Profile::Device,
                Profile::Server,
                Profile::Headend,
            ] {
                for kb in [1, 4, 32, 256] {
                    let config = Config::for_profile(profile, SourceKind::TsHttp);
                    let t = std::time::Instant::now();
                    let o = play_reads(&c, config, 0, (kb * KB / PACKET).max(1));
                    println!(
                        "T {rate:>5} kbit/s burst {burst} {profile:?} read {kb:>3} KB: {} ({} ms)",
                        line(&o),
                        t.elapsed().as_millis()
                    );
                }
            }
        }
    }
}
