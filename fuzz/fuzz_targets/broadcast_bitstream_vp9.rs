#![no_main]

use broadcast_bitstream::vp9::{SuperframeIndex, Vp9FrameHeader, Vp9Limits, Vp9StreamState};
use broadcast_core::traits::{Parse, Serialize};
use broadcast_core::Profile;
use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    let limits = Vp9Limits::for_profile(Profile::Embedded);
    if let Ok(index) = SuperframeIndex::parse(data) {
        if let Ok(bytes) = index.try_to_bytes() {
            assert_eq!(bytes.as_slice(), data, "superframe index must round-trip byte-exactly");
        }
    }
    let mut state = Vp9StreamState::default();
    let ranges = SuperframeIndex::split_sample(data, &limits).unwrap_or_default();
    for range in ranges {
        let offset = usize::try_from(range.offset()).unwrap_or(0);
        let len = usize::try_from(range.len()).unwrap_or(0);
        let frame = data.get(offset..offset.saturating_add(len)).unwrap_or(&[]);
        let _ = Vp9FrameHeader::parse(frame, &mut state, &limits);
    }
});
