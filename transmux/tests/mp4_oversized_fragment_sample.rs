//! One fragment sample larger than the caller's `max_sample_bytes` is reported
//! and skipped without being buffered, in both modes; the samples around it
//! are delivered and the stream goes on.
#![cfg(feature = "std")]

use broadcast_core::stage::{Demand, Instant, Stage};
use test_alloc::ThreadCapped;
use transmux::DemuxEvent;
use transmux::mp4_demux::{Mp4Demux, Mp4DemuxConfig, Mp4Input};

const BUDGET: usize = 64 << 20;

#[global_allocator]
static ALLOC: ThreadCapped<BUDGET> = ThreadCapped::new();

const TRACK_ID: u32 = 1;
const SMALL: usize = 32;
const BIG: usize = 2 << 20;
const SAMPLE_LIMIT: u32 = 64 << 10;
const FRAGMENT_LIMIT: u64 = 4 << 20;
const CHUNK: usize = 16 << 10;
const HELD_BOUND: usize = 1 << 20;
const TFHD_BASE_DATA_OFFSET_PRESENT: u32 = 0x000001;
const TRUN_DATA_OFFSET: u32 = 0x000001;
const TRUN_SAMPLE_SIZE: u32 = 0x000200;

fn box_bytes(ty: &[u8; 4], payload: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(8 + payload.len());
    out.extend_from_slice(&((8 + payload.len()) as u32).to_be_bytes());
    out.extend_from_slice(ty);
    out.extend_from_slice(payload);
    out
}

fn container(ty: &[u8; 4], kids: &[Vec<u8>]) -> Vec<u8> {
    box_bytes(ty, &kids.concat())
}

fn moof(base: u64, sizes: &[usize]) -> Vec<u8> {
    let mut mfhd = vec![0u8; 4];
    mfhd.extend_from_slice(&1u32.to_be_bytes());
    let mut tfhd = Vec::new();
    tfhd.extend_from_slice(&TFHD_BASE_DATA_OFFSET_PRESENT.to_be_bytes());
    tfhd.extend_from_slice(&TRACK_ID.to_be_bytes());
    tfhd.extend_from_slice(&base.to_be_bytes());
    let mut trun = Vec::new();
    trun.extend_from_slice(&(TRUN_DATA_OFFSET | TRUN_SAMPLE_SIZE).to_be_bytes());
    trun.extend_from_slice(&(sizes.len() as u32).to_be_bytes());
    trun.extend_from_slice(&0i32.to_be_bytes());
    for size in sizes {
        trun.extend_from_slice(&(*size as u32).to_be_bytes());
    }
    container(
        b"moof",
        &[
            box_bytes(b"mfhd", &mfhd),
            container(
                b"traf",
                &[box_bytes(b"tfhd", &tfhd), box_bytes(b"trun", &trun)],
            ),
        ],
    )
}

fn prefix_through_moov(file: &[u8]) -> Vec<u8> {
    let mut offset = 0usize;
    while offset + 8 <= file.len() {
        let size = u32::from_be_bytes([
            file[offset],
            file[offset + 1],
            file[offset + 2],
            file[offset + 3],
        ]) as usize;
        if &file[offset + 4..offset + 8] == b"moov" {
            return file[..offset + size].to_vec();
        }
        offset += size;
    }
    panic!("no moov in the fixture");
}

fn hostile_file() -> Vec<u8> {
    let fixture = test_fixtures::path("mp4/cenc-layouts/clear-ffmpeg-default.mp4");
    let bytes = std::fs::read(&fixture).expect("read the clear fMP4 fixture");
    let mut file = prefix_through_moov(&bytes);
    let sizes = [SMALL, BIG, SMALL];
    let moof_len = moof(0, &sizes).len();
    let payload_at = (file.len() + moof_len + 8) as u64;
    file.extend(moof(payload_at, &sizes));
    let mut payload = vec![0xA1; SMALL];
    payload.extend(vec![0xB2; BIG]);
    payload.extend(vec![0xC3; SMALL]);
    file.extend(box_bytes(b"mdat", &payload));
    file
}

fn config(len: u64) -> Mp4DemuxConfig {
    let mut limits = test_harness::isobmff_limits();
    limits.max_sample_bytes = SAMPLE_LIMIT;
    limits.max_fragment_bytes = FRAGMENT_LIMIT;
    Mp4DemuxConfig::new(limits).with_total_len(Some(len))
}

struct Run {
    samples: Vec<Vec<u8>>,
    damaged: usize,
    largest_request: usize,
    held: usize,
}

fn tally(demux: &mut Mp4Demux, run: &mut Run) {
    while let Some(event) = demux.poll() {
        match event {
            DemuxEvent::Sample { sample, .. } => run.samples.push(sample.data.to_vec()),
            DemuxEvent::Damage(_) => run.damaged += 1,
            _ => {}
        }
    }
}

fn run(file: &[u8], seekable: bool) -> Run {
    let mut run = Run {
        samples: Vec::new(),
        damaged: 0,
        largest_request: 0,
        held: 0,
    };
    let len = file.len() as u64;
    let mut demux = if seekable {
        Mp4Demux::seekable(config(len))
    } else {
        Mp4Demux::sequential(config(len))
    };
    ThreadCapped::<BUDGET>::reset_peak();
    let base = ThreadCapped::<BUDGET>::live();
    let mut fed = 0usize;
    loop {
        tally(&mut demux, &mut run);
        match demux.demand() {
            Demand::At { offset, len } => {
                run.largest_request = run.largest_request.max(len);
                let start = usize::try_from(offset).expect("offset");
                let end = start.saturating_add(len).min(file.len());
                let bytes = file.get(start..end).unwrap_or(&[]).to_vec();
                demux
                    .feed(
                        Mp4Input::At {
                            offset,
                            bytes: bytes.into(),
                        },
                        Instant::ZERO,
                    )
                    .expect("feed at");
            }
            Demand::Next { hint } => {
                if fed >= file.len() {
                    break;
                }
                let take = hint.max(1).min(CHUNK).min(file.len() - fed);
                demux
                    .feed(Mp4Input::Next(&file[fed..fed + take]), Instant::ZERO)
                    .expect("a sample over the limit must not end the stream");
                fed += take;
            }
            _ => break,
        }
    }
    demux.finish().expect("finish");
    tally(&mut demux, &mut run);
    run.held = ThreadCapped::<BUDGET>::peak().saturating_sub(base);
    run
}

fn assert_skipped(run: &Run, mode: &str) {
    let sizes: Vec<usize> = run.samples.iter().map(Vec::len).collect();
    assert_eq!(
        sizes,
        [SMALL, SMALL],
        "{mode}: the samples around the big one"
    );
    assert!(run.damaged >= 1, "{mode}: the skipped sample is reported");
    assert!(
        run.held < HELD_BOUND + 2 * (SAMPLE_LIMIT as usize),
        "{mode}: held {} bytes",
        run.held
    );
}

#[test]
fn a_sequential_stream_skips_a_fragment_sample_over_the_limit() {
    let file = hostile_file();
    assert_skipped(&run(&file, false), "sequential");
}

#[test]
fn a_seekable_stream_never_requests_a_fragment_sample_over_the_limit() {
    let file = hostile_file();
    let outcome = run(&file, true);
    assert_skipped(&outcome, "seekable");
    assert!(
        outcome.largest_request < BIG,
        "requested {} bytes",
        outcome.largest_request
    );
}

#[test]
fn a_strict_demuxer_refuses_a_fragment_sample_over_the_limit() {
    let file = hostile_file();
    let mut demux =
        Mp4Demux::sequential(config(file.len() as u64).with_mode(isobmff::Mode::Strict));
    let mut refused = false;
    let mut fed = 0usize;
    while let Demand::Next { hint } = demux.demand() {
        if fed >= file.len() {
            break;
        }
        let take = hint.max(1).min(CHUNK).min(file.len() - fed);
        if demux
            .feed(Mp4Input::Next(&file[fed..fed + take]), Instant::ZERO)
            .is_err()
        {
            refused = true;
            break;
        }
        fed += take;
    }
    assert!(refused);
}
