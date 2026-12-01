//! Allocation evidence for #4351: past the one copy that reassembles a PES
//! packet from its TS payloads (and the resynchroniser's copy of the transport
//! bytes), the demuxer hands each payload byte on as a view of the reassembled
//! buffer instead of copying it again. The bytes allocated while a stream is
//! fed in transport-sized pieces and its events are drained as they arrive, as
//! a multiple of the input size.

use test_alloc::ThreadCounting;
use transmux::{DemuxEvent, StreamingTsDemux};

#[global_allocator]
static GLOBAL: ThreadCounting = ThreadCounting::new();

const FEED_PIECE: usize = 188 * 64;

fn allocated_x100(name: &str) -> usize {
    let bytes = test_fixtures::read(name);
    let (delivered, snapshot) = ThreadCounting::measure(|| {
        let mut demux = StreamingTsDemux::new(test_harness::collect::ts_limits());
        let mut delivered = 0usize;
        let mut drain = |demux: &mut StreamingTsDemux| {
            while let Some(event) = demux.poll_event() {
                if let DemuxEvent::Sample { sample, .. } = event {
                    delivered += sample.data.len();
                }
            }
        };
        for piece in bytes.chunks(FEED_PIECE) {
            demux.feed(piece).expect("feed");
            drain(&mut demux);
        }
        demux.finish().expect("finish");
        drain(&mut demux);
        delivered
    });
    assert!(delivered > 0, "{name}: no samples");
    let x100 = snapshot.bytes * 100 / bytes.len();
    eprintln!(
        "{name}: {} bytes allocated, {delivered} delivered, input {} = {x100}/100 x input",
        snapshot.bytes,
        bytes.len()
    );
    x100
}

#[test]
fn an_audio_only_stream_copies_each_payload_byte_once_after_reassembly() {
    let x100 = allocated_x100("ts/aac-5-1-640k.ts");
    assert!(x100 <= 270, "{x100}/100 x input");
}

#[test]
fn a_video_stream_copies_each_payload_byte_once_after_reassembly() {
    let x100 = allocated_x100("ts/h264-aac-40s.ts");
    assert!(x100 <= 370, "{x100}/100 x input");
}
