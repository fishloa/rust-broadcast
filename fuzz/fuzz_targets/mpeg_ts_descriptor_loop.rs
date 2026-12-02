#![no_main]

use libfuzzer_sys::fuzz_target;
use mpeg_ts::descriptor_loop::{RawDescriptorLoop, frame_at};
use mpeg_ts::ts::payload_range;

const OFFSET_WIDTH: usize = 8;
const PACKET: usize = 188;

fuzz_target!(|data: &[u8]| {
    let Some((offset, bytes)) = data.split_first_chunk::<OFFSET_WIDTH>() else {
        return;
    };
    let offset = usize::from_le_bytes(*offset);
    if let Ok(entry) = frame_at(bytes, offset) {
        assert!(entry.raw.len() <= bytes.len());
        assert_eq!(entry.raw.len(), entry.body.len() + 2);
    }
    let mut at = 0;
    let mut framed = 0;
    while let Ok(entry) = frame_at(bytes, at) {
        at += entry.raw.len();
        framed += entry.raw.len();
    }
    let walked: usize = RawDescriptorLoop::new(bytes)
        .parse_with(|_, body| body.len() + 2)
        .map_while(Result::ok)
        .sum();
    assert_eq!(framed, walked);
    if let Some(packet) = bytes.first_chunk::<PACKET>() {
        if let Some(range) = payload_range(packet) {
            assert!(range.end <= PACKET && range.start < range.end);
        }
    }
});
