#![no_main]

use broadcast_bitstream::frame::{
    Ac3Sync, AdtsSync, DtsSync, Eac3Sync, FrameSync, MpegAudioSync, SyncParse, find_sync,
    split_frames_with_tail,
};
use broadcast_bitstream::{Findings, FrameScan};
use libfuzzer_sys::fuzz_target;

// Fuzz the audio-frame sync walk on arbitrary bytes with every framing: the
// walk must never panic, its frames must be non-empty and inside the buffer,
// the reported tail must start at or before the buffer's end, and every
// emitted offset parses as whatever the framing thinks it is (the walk only
// ever reports a start it accepted, so re-reading it is never a "not a frame").
fn walk<F: FrameSync>(data: &[u8]) {
    let mut findings = Findings::new();
    let split = split_frames_with_tail::<F>(data, &mut findings);
    assert!(split.tail_start() <= data.len());
    for (start, frame, _) in split.frames() {
        assert!(!frame.is_empty());
        assert!(start + frame.len() <= data.len());
        assert!(
            !matches!(F::parse(frame), SyncParse::NotSync),
            "an emitted frame no longer parses at {start}"
        );
    }
    let _ = find_sync::<F>(data, &mut FrameScan::new());
}

fuzz_target!(|data: &[u8]| {
    walk::<MpegAudioSync>(data);
    walk::<AdtsSync>(data);
    walk::<Ac3Sync>(data);
    walk::<Eac3Sync>(data);
    walk::<DtsSync>(data);
});
