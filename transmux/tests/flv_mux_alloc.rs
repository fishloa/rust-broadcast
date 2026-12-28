//! `FlvMuxStage` copies each sample's payload through temporary buffers it
//! need not allocate: the body was built into a fresh `Vec`, the tag framing
//! was built into a second `Vec`, and a third `Vec` carried the tag out.
//! A body is now written into the stream's reusable scratch buffer and the tag
//! written once into its output buffer: one allocation and one payload copy per
//! frame tag, no per-tag `Vec` beyond the output itself.
//!
//! Counted with a thread-local allocator: one `FlvMuxStage` pass over the real
//! FLV fixture (`flv/av.flv`, 206 frame tags) made 1180 allocations and
//! 209 244 bytes before, 560 allocations and 85 259 bytes after (the opening
//! metadata/track tags being most of the constant part).

#![cfg(feature = "flv")]

use broadcast_core::stage::{Instant, Stage};
use test_alloc::ThreadCounting;
use transmux::FlvMuxStage;
use transmux::mux_stage::MuxInput;

#[global_allocator]
static GLOBAL: ThreadCounting = ThreadCounting::new();

const FIXTURE: &str = "flv/av.flv";
const MAX_ALLOC_BYTES_X100: usize = 140;

#[test]
fn flv_mux_builds_frame_tags_without_per_tag_temporary_buffers() {
    let bytes = test_fixtures::read(FIXTURE);
    let media = test_harness::collect::media_from_flv(&bytes).expect("demux flv");
    let samples: usize = media.tracks.iter().map(|t| t.samples.len()).sum();
    let mut stage = FlvMuxStage::new();
    for track in &media.tracks {
        stage
            .feed(MuxInput::Track(Box::new(track.spec.clone())), Instant::ZERO)
            .expect("track");
    }
    let mut out_bytes = 0usize;
    let ((), snap) = ThreadCounting::measure(|| {
        for track in &media.tracks {
            for sample in &track.samples {
                stage
                    .feed(
                        MuxInput::Sample {
                            track: track.spec.track_id,
                            sample: sample.clone(),
                        },
                        Instant::ZERO,
                    )
                    .expect("sample");
                while let Some(item) = stage.poll() {
                    if let transmux::mux_stage::MuxOutput::Bytes(b) = item {
                        out_bytes += b.len();
                    }
                }
            }
        }
        stage.finish().expect("finish");
        while let Some(item) = stage.poll() {
            if let transmux::mux_stage::MuxOutput::Bytes(b) = item {
                out_bytes += b.len();
            }
        }
    });
    let x100 = snap.bytes * 100 / out_bytes.max(1);
    eprintln!(
        "flv mux: samples={samples} out={out_bytes} allocs={} bytes={} ({x100}/100 x out)",
        snap.allocs, snap.bytes
    );
    assert!(out_bytes > 0);
    assert!(
        snap.allocs <= samples * 3 + 150,
        "{} allocations for {samples} frame tags: one output Vec per tag and one scratch buffer",
        snap.allocs
    );
    assert!(
        x100 <= MAX_ALLOC_BYTES_X100,
        "{x100}/100 x output: each tag's body is copied once into one buffer"
    );
}
