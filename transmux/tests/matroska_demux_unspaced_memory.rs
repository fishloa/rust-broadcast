//! Tracks whose Blocks never show a positive gap held up to the element cap
//! each, so 256 such tracks held 256 times that cap (#4340). The caller's
//! `max_unspaced_hold_bytes` now bounds them together;
//! `test_alloc::ThreadCapped` aborts the run if this thread's live bytes pass
//! [`BUDGET`].
#![cfg(all(feature = "std", feature = "matroska"))]

use broadcast_core::stage::Instant;
use broadcast_core::stage::Stage;
use test_alloc::ThreadCapped;
use transmux::DemuxEvent;
use transmux::matroska_demux::{MatroskaDemux, MatroskaDemuxConfig, MatroskaInput};

const BUDGET: usize = 48 << 20;

#[global_allocator]
static ALLOC: ThreadCapped<BUDGET> = ThreadCapped::new();

const TRACKS: u16 = 256;
const BLOCKS_PER_TRACK: usize = 8;
const FRAME_BYTES: usize = 64 << 10;
const UNSPACED: usize = 1 << 20;
const HELD: usize = 1 << 20;

const UNKNOWN_SIZE_8: [u8; 8] = [0x01, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF];
const LEN_BYTES: usize = 7;

fn element(id: &[u8], payload: &[u8]) -> Vec<u8> {
    let mut bytes = id.to_vec();
    bytes.push(0x01);
    bytes.extend_from_slice(&u64::try_from(payload.len()).unwrap().to_be_bytes()[1..=LEN_BYTES]);
    bytes.extend_from_slice(payload);
    bytes
}

fn uint(value: u64) -> Vec<u8> {
    value.to_be_bytes().to_vec()
}

fn opus_head() -> Vec<u8> {
    let mut head = b"OpusHead".to_vec();
    head.extend_from_slice(&[1, 1, 0, 0]);
    head.extend_from_slice(&48_000u32.to_le_bytes());
    head.extend_from_slice(&[0, 0, 0]);
    head
}

fn track_entry(number: u16) -> Vec<u8> {
    let mut entry = element(&[0xD7], &uint(u64::from(number)));
    entry.extend(element(&[0x73, 0xC5], &uint(u64::from(number))));
    entry.extend(element(&[0x83], &uint(2)));
    entry.extend(element(&[0x86], b"A_OPUS"));
    entry.extend(element(&[0x63, 0xA2], &opus_head()));
    let mut audio = element(&[0xB5], &48_000f64.to_be_bytes());
    audio.extend(element(&[0x9F], &uint(1)));
    entry.extend(element(&[0xE1], &audio));
    element(&[0xAE], &entry)
}

fn simple_block(number: u16) -> Vec<u8> {
    let mut block = vec![
        0x40 | u8::try_from(number >> 8).unwrap(),
        number.to_be_bytes()[1],
    ];
    block.extend_from_slice(&[0, 0, 0x80]);
    block.extend(core::iter::repeat_n(0xAA, FRAME_BYTES));
    element(&[0xA3], &block)
}

#[test]
fn tracks_without_a_block_gap_hold_no_more_than_the_callers_bound_together() {
    let mut stream = vec![0x1A, 0x45, 0xDF, 0xA3];
    let mut header = element(&[0x42, 0x82], b"matroska");
    header.extend(element(&[0x42, 0x87], &uint(4)));
    header.extend(element(&[0x42, 0x85], &uint(2)));
    stream.push(0x01);
    stream.extend_from_slice(&u64::try_from(header.len()).unwrap().to_be_bytes()[1..=LEN_BYTES]);
    stream.extend(header);
    stream.extend_from_slice(&[0x18, 0x53, 0x80, 0x67]);
    stream.extend_from_slice(&UNKNOWN_SIZE_8);
    let mut tracks = Vec::new();
    for number in 1..=TRACKS {
        tracks.extend(track_entry(number));
    }
    stream.extend(element(&[0x16, 0x54, 0xAE, 0x6B], &tracks));
    stream.extend_from_slice(&[0x1F, 0x43, 0xB6, 0x75]);
    stream.extend_from_slice(&UNKNOWN_SIZE_8);
    stream.extend(element(&[0xE7], &uint(0)));

    let mut demux = MatroskaDemux::sequential(
        MatroskaDemuxConfig::for_profile(broadcast_core::Profile::Headend)
            .with_limits(test_harness::collect::matroska_limits())
            .with_max_held_bytes(HELD)
            .with_max_unspaced_hold_bytes(UNSPACED),
    );
    let mut announced = 0usize;
    let mut samples = 0usize;
    let mut drain = |demux: &mut MatroskaDemux| {
        while let Some(event) = demux.poll() {
            match event {
                DemuxEvent::TrackAdded(_) => announced += 1,
                DemuxEvent::Sample { .. } => samples += 1,
                _ => {}
            }
        }
    };
    ThreadCapped::<BUDGET>::reset_peak();
    let base = ThreadCapped::<BUDGET>::live();
    demux
        .feed(MatroskaInput::Next(&stream), Instant::ZERO)
        .expect("feed the head");
    drain(&mut demux);
    for _ in 0..BLOCKS_PER_TRACK {
        for number in 1..=TRACKS {
            demux
                .feed(MatroskaInput::Next(&simple_block(number)), Instant::ZERO)
                .expect("feed a block");
            drain(&mut demux);
        }
    }
    let peak = ThreadCapped::<BUDGET>::peak().saturating_sub(base);
    assert_eq!(announced, usize::from(TRACKS), "every track is announced");
    assert!(samples > 0, "blocks flow once the bound is reached");
    let awaiting_a_successor = usize::from(TRACKS) * (FRAME_BYTES + 1);
    assert!(
        peak < awaiting_a_successor + UNSPACED * 4,
        "peak {peak} bytes: one Block per track awaits its successor ({awaiting_a_successor}), the rest is bounded by {UNSPACED}"
    );
}
