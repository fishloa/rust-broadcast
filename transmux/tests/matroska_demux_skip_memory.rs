//! A forward-only `MatroskaDemux` kept every byte of an element the reader
//! skips (an `Attachments` font, a `Tag`, a `Void`) until the reader's next
//! read position arrived, so one attachment sized the memory (#4341).
//! `test_alloc::ThreadCapped` aborts the run if this thread's live bytes pass
//! [`BUDGET`].
#![cfg(all(feature = "std", feature = "matroska"))]

use broadcast_core::stage::Instant;
use broadcast_core::stage::Stage;
use test_alloc::ThreadCapped;
use transmux::DemuxEvent;
use transmux::matroska_demux::{MatroskaDemux, MatroskaDemuxConfig, MatroskaInput};

const BUDGET: usize = 16 << 20;

#[global_allocator]
static ALLOC: ThreadCapped<BUDGET> = ThreadCapped::new();

const ATTACHMENT_BYTES: usize = 128 << 20;
const CHUNK: usize = 64 << 10;
const HELD: usize = 2 << 20;
const UNSPACED: usize = 2 << 20;

const SEGMENT_ID_LEN: usize = 4;
const SEGMENT_SIZE_LEN: usize = 8;
const ATTACHMENTS_ID: [u8; 4] = [0x19, 0x41, 0xA4, 0x69];
const UNKNOWN_SIZE_8: [u8; SEGMENT_SIZE_LEN] = [0x01, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF];
const SEGMENT_ID: [u8; SEGMENT_ID_LEN] = [0x18, 0x53, 0x80, 0x67];

fn samples_of(chunks: impl Iterator<Item = Vec<u8>>) -> (usize, usize) {
    let mut demux = MatroskaDemux::sequential(
        MatroskaDemuxConfig::for_profile(broadcast_core::Profile::Headend)
            .with_limits(test_harness::collect::matroska_limits())
            .with_max_held_bytes(HELD)
            .with_max_unspaced_hold_bytes(UNSPACED),
    );
    let mut samples = 0usize;
    ThreadCapped::<BUDGET>::reset_peak();
    let base = ThreadCapped::<BUDGET>::live();
    for chunk in chunks {
        demux
            .feed(MatroskaInput::Next(&chunk), Instant::ZERO)
            .expect("feed");
        while let Some(event) = demux.poll() {
            if matches!(event, DemuxEvent::Sample { .. }) {
                samples += 1;
            }
        }
    }
    demux.finish().expect("finish");
    while let Some(event) = demux.poll() {
        if matches!(event, DemuxEvent::Sample { .. }) {
            samples += 1;
        }
    }
    (samples, ThreadCapped::<BUDGET>::peak().saturating_sub(base))
}

#[test]
fn a_skipped_attachment_is_discarded_as_it_arrives() {
    let fixture = test_fixtures::read("mkv/h264-aac.mkv");
    let segment = fixture
        .windows(SEGMENT_ID_LEN)
        .position(|window| window == SEGMENT_ID)
        .expect("a Segment");
    let body = segment + SEGMENT_ID_LEN + SEGMENT_SIZE_LEN;
    let mut head = fixture[..segment + SEGMENT_ID_LEN].to_vec();
    head.extend_from_slice(&UNKNOWN_SIZE_8);
    let tail = fixture[body..].to_vec();
    drop(fixture);

    let plain = {
        let mut whole = head.clone();
        whole.extend_from_slice(&tail);
        samples_of(core::iter::once(whole)).0
    };
    assert!(plain > 0, "the fixture carries samples");

    let mut element = ATTACHMENTS_ID.to_vec();
    let size = u64::try_from(ATTACHMENT_BYTES).unwrap();
    element.push(0x01);
    element.extend_from_slice(&size.to_be_bytes()[1..]);
    let mut remaining = ATTACHMENT_BYTES;
    let mut stage = 0usize;
    let mut tail_chunks = tail.chunks(CHUNK).map(<[u8]>::to_vec);
    let chunks = core::iter::from_fn(|| match stage {
        0 => {
            stage = 1;
            let mut first = head.clone();
            first.extend_from_slice(&element);
            Some(first)
        }
        1 if remaining > 0 => {
            let take = remaining.min(CHUNK);
            remaining -= take;
            Some(vec![0u8; take])
        }
        _ => {
            stage = 2;
            tail_chunks.next()
        }
    });
    let (samples, peak) = samples_of(chunks);
    assert_eq!(samples, plain, "the attachment changes no sample");
    assert!(
        peak < ATTACHMENT_BYTES / 8,
        "peak {peak} bytes while skipping {ATTACHMENT_BYTES}"
    );
}
