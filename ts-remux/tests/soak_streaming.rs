//! Soak: remuxing generated multi-gigabyte inputs holds the queues, not the captures. The live
//! bytes above entry stay under a fixed bound however long the inputs are.
//!
//! Always runs at a small size; `RUST_BROADCAST_SOAK=1` raises it to 4 GiB across the two inputs.
//! `RUST_BROADCAST_SOAK_BYTES` overrides either.

use std::fs::File;
use std::io::Read;
use std::num::NonZeroUsize;
use std::time::Duration;

use broadcast_core::stage::{Instant, Stage};
use mpeg_ts::pid::Pid;
use test_alloc::ThreadCapped;
use ts_remux::{
    Bitrate, Fed, InputConfig, InputId, Out, Overflow, Pacing, PidAllocator, Remux, RemuxConfig,
    RemuxLimits, Selection,
};

const BUDGET: usize = 256 * 1024 * 1024;
const STREAM_BOUND: usize = 24 * 1024 * 1024;
const ALWAYS_ON_BYTES: u64 = 8 * 1024 * 1024;
const SOAK_BYTES: u64 = 4 * 1024 * 1024 * 1024;
const READ_PACKETS: usize = 64;
const PACKET: usize = 188;

#[global_allocator]
static ALLOC: ThreadCapped<BUDGET> = ThreadCapped::new();

fn nz(n: usize) -> NonZeroUsize {
    NonZeroUsize::new(n).expect("non-zero")
}

fn target_bytes() -> u64 {
    if let Some(bytes) = std::env::var_os("RUST_BROADCAST_SOAK_BYTES")
        .and_then(|value| value.to_str().and_then(|text| text.parse::<u64>().ok()))
    {
        return bytes;
    }
    if std::env::var_os("RUST_BROADCAST_SOAK").as_deref() == Some(std::ffi::OsStr::new("1")) {
        SOAK_BYTES
    } else {
        ALWAYS_ON_BYTES
    }
}

fn config() -> RemuxConfig {
    let limits = RemuxLimits {
        max_queued_packets_per_input: nz(4096),
        max_displacement: Duration::from_millis(200),
        startup_wait: Duration::from_millis(500),
        pre_resolve_packets: 4096,
        max_burst_packets: nz(512),
        max_programmes: nz(32),
        si_gate_capacity: nz(4096),
        max_si_queue_packets: nz(4096),
        pcr_max_interval: Duration::from_millis(100),
        max_pending_reports: nz(1024),
        max_report_keys: 256,
    };
    RemuxConfig::new(
        0x0042,
        Bitrate::bps(38_000_000).expect("rate"),
        Pacing::Free,
        PidAllocator::new(Pid::from_const(0x0100), Pid::from_const(0x1F00)).expect("range"),
        limits,
    )
}

struct Source {
    file: File,
    buf: Vec<u8>,
    done: bool,
}

#[test]
fn big_inputs_remux_under_a_fixed_budget() {
    let target = target_bytes();
    let dir = std::path::PathBuf::from(env!("CARGO_TARGET_TMPDIR"));
    let _ = std::fs::create_dir_all(&dir);
    let names = ["soak-remux-a.ts", "soak-remux-b.ts"];
    let fixtures = ["ts/h264-aac.ts", "ts/gulli-opengop.ts"];
    let mut sources = Vec::new();
    for (name, fixture) in names.iter().zip(fixtures) {
        let path = dir.join(name);
        let written =
            test_harness::big_media::write_big_ts(&path, &test_fixtures::path(fixture), target / 2);
        assert!(written.bytes >= target / 2);
        sources.push((
            path.clone(),
            Source {
                file: File::open(&path).expect("opens"),
                buf: vec![0; READ_PACKETS * PACKET],
                done: false,
            },
        ));
    }

    let baseline = ThreadCapped::<BUDGET>::live();
    ThreadCapped::<BUDGET>::reset_peak();

    let mut remux = Remux::new(config()).expect("remux");
    for id in 0..sources.len() {
        remux
            .add_input(
                InputId(id as u16),
                InputConfig::new(Selection::All, Overflow::Backpressure),
            )
            .expect("input");
    }
    let mut out_bytes = 0u64;
    let mut out_packets_whole = true;
    let mut drain = |remux: &mut Remux| {
        while let Some(out) = remux.poll() {
            if let Out::Packets { bytes, .. } = out {
                out_bytes += bytes.len() as u64;
                out_packets_whole &= bytes.len() % PACKET == 0;
            }
        }
    };
    loop {
        let want: Vec<InputId> = remux.starving().collect();
        if want.is_empty() {
            drain(&mut remux);
            if remux.starving().next().is_none() {
                break;
            }
            continue;
        }
        for id in want {
            let (_, source) = &mut sources[usize::from(id.0)];
            if source.done {
                remux.finish_input(id);
                continue;
            }
            let n = source.file.read(&mut source.buf).expect("reads");
            let whole = n - n % PACKET;
            if whole == 0 {
                source.done = true;
                remux.finish_input(id);
                continue;
            }
            remux
                .feed(
                    Fed {
                        input: id,
                        bytes: &source.buf[..whole],
                    },
                    Instant::ZERO,
                )
                .expect("feed");
        }
        drain(&mut remux);
    }
    remux.finish().expect("finish");
    drain(&mut remux);

    let peak = ThreadCapped::<BUDGET>::peak();
    let extra = peak.saturating_sub(baseline);
    println!(
        "soak_streaming (ts-remux): {target} bytes in, {out_bytes} bytes out, peak {peak} bytes \
         ({extra} above entry), bound {STREAM_BOUND}"
    );
    assert!(
        extra <= STREAM_BOUND,
        "the remux held {extra} live bytes above entry"
    );
    assert!(out_packets_whole);
    assert!(out_bytes >= target / 2);
    for (path, _) in sources {
        let _ = std::fs::remove_file(path);
    }
}
