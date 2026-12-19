//! Pinning bound for the sequentially read sample (#4945): holding one tiny
//! sample never pins a huge one. The live bytes retained after the demuxer
//! drops stay near the tiny samples the consumer still holds, not near the
//! chunk they came from.
#![cfg(all(feature = "std", feature = "matroska"))]

use broadcast_core::stage::{Demand, Instant, Stage};
use bytes::Bytes;
use core::num::NonZeroUsize;
use test_alloc::ThreadCapped;
use transmux::DemuxEvent;
use transmux::matroska_demux::{MatroskaDemux, MatroskaDemuxConfig, MatroskaInput};
use transmux::mp4_demux::{Mp4Demux, Mp4DemuxConfig, Mp4Input};

/// This thread's live-byte accounting runs uncapped: the test reads live
/// bytes, not a budget.
const BUDGET: usize = usize::MAX;

#[global_allocator]
static ALLOC: ThreadCapped<BUDGET> = ThreadCapped::new();

const CHUNK: usize = 64 * 1024;
/// The largest sample the consumer keeps: tiny beside the huge ones.
const TINY_MAX: usize = 1024;
/// The stream the pin test reads: the long one, whose huge frames dwarf the
/// tiny ones; a short fixture's frames are too small to pin anything.
const MKV_FIXTURE: &str = "video/stream-throughput/throughput-long.webm";
/// What the consumer may still hold above the tiny samples it kept: the
/// demuxer's state and the framework's own bookkeeping.
const HELD_OVERHEAD: usize = 256 * 1024;

fn hold_tiny_mp4(bytes: &[u8]) -> (Vec<Bytes>, usize) {
    let total_len = u64::try_from(bytes.len()).expect("length fits");
    let config = Mp4DemuxConfig::new(test_harness::collect::isobmff_limits())
        .with_total_len(Some(total_len))
        .with_read_window(Some(NonZeroUsize::new(CHUNK * 16).expect("window")));
    let (held, held_len) = {
        let mut held: Vec<Bytes> = Vec::new();
        {
            let mut demux = Mp4Demux::sequential(config);
            let drain = |demux: &mut Mp4Demux, held: &mut Vec<Bytes>| {
                while let Some(event) = demux.poll() {
                    if let DemuxEvent::Sample { sample, .. } = event
                        && sample.data.len() <= TINY_MAX
                    {
                        held.push(sample.data);
                    }
                }
            };
            let mut offset = 0usize;
            while offset < bytes.len() {
                let want = match demux.demand() {
                    Demand::Saturated => break,
                    Demand::Next { hint } => hint.max(1),
                    Demand::At { len, .. } => len.max(1),
                    _ => 1,
                };
                let take = want.min(CHUNK).min(bytes.len() - offset);
                demux
                    .feed(Mp4Input::Next(&bytes[offset..offset + take]), Instant::ZERO)
                    .expect("feed");
                offset += take;
                drain(&mut demux, &mut held);
            }
            demux.finish().expect("finish");
            drain(&mut demux, &mut held);
        }
        let held_len: usize = held.iter().map(Bytes::len).sum();
        (held, held_len)
    };
    (held, held_len)
}

fn hold_tiny_mkv(bytes: &[u8]) -> (Vec<Bytes>, usize) {
    let config = MatroskaDemuxConfig::for_profile(broadcast_core::Profile::Headend)
        .with_limits(test_harness::collect::matroska_limits())
        .with_max_held_bytes(4 << 20)
        .with_max_unspaced_hold_bytes(4 << 20);
    let (held, held_len) = {
        let mut held: Vec<Bytes> = Vec::new();
        {
            let mut demux = MatroskaDemux::sequential(config);
            let drain = |demux: &mut MatroskaDemux, held: &mut Vec<Bytes>| {
                while let Some(event) = demux.poll() {
                    if let DemuxEvent::Sample { sample, .. } = event
                        && sample.data.len() <= TINY_MAX
                    {
                        held.push(sample.data);
                    }
                }
            };
            for chunk in bytes.chunks(CHUNK) {
                demux
                    .feed(MatroskaInput::Next(chunk), Instant::ZERO)
                    .expect("feed");
                drain(&mut demux, &mut held);
            }
            demux.feed(MatroskaInput::Eof, Instant::ZERO).expect("eof");
            demux.finish().expect("finish");
            drain(&mut demux, &mut held);
        }
        let held_len: usize = held.iter().map(Bytes::len).sum();
        (held, held_len)
    };
    (held, held_len)
}

fn assert_bounded(what: &str, input: usize, held: &[Bytes], held_len: usize, retained: usize) {
    assert!(!held.is_empty(), "{what}: tiny samples were held");
    let bound = held_len + HELD_OVERHEAD;
    assert!(
        retained < bound && retained < input / 2,
        "{what}: {retained} bytes retained for {held_len} bytes of {} held tiny samples \
         (input {input}): a chunk is pinned",
        held.len()
    );
}

#[test]
fn holding_a_tiny_matroska_sample_does_not_pin_the_huge_one() {
    let Some(bytes) = test_fixtures::require_bytes(MKV_FIXTURE, "mkv") else {
        return;
    };
    let before = ThreadCapped::<BUDGET>::live();
    let (held, held_len) = hold_tiny_mkv(&bytes);
    let retained = ThreadCapped::<BUDGET>::live().saturating_sub(before);
    assert_bounded("matroska", bytes.len(), &held, held_len, retained);
    drop(held);
}

#[test]
fn holding_a_tiny_mp4_sample_does_not_pin_the_huge_one() {
    let Some(bytes) = test_fixtures::require_bytes(
        "video/dolby-vision/iphone18promax-dv-p8.4-2160p30-7s.mp4",
        "mp4",
    ) else {
        return;
    };
    let before = ThreadCapped::<BUDGET>::live();
    let (held, held_len) = hold_tiny_mp4(&bytes);
    let retained = ThreadCapped::<BUDGET>::live().saturating_sub(before);
    assert_bounded("mp4", bytes.len(), &held, held_len, retained);
    drop(held);
}
