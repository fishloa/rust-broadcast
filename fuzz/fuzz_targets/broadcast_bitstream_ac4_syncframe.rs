#![no_main]

use broadcast_bitstream::ac4_syncframe::{
    Ac4FrameTiming, build_syncframe, parse_syncframe, split_syncframes,
};
use libfuzzer_sys::fuzz_target;

// Fuzz the AC-4 sync frame parser, splitter and DSI timing on arbitrary bytes.
// Every split frame lies inside the input, and a rebuilt frame parses back to
// the same raw frame.
fuzz_target!(|data: &[u8]| {
    let _ = parse_syncframe(data);
    let _ = Ac4FrameTiming::from_dsi(data);
    let mut consumed = 0usize;
    for frame in split_syncframes(data) {
        consumed += frame.total_len();
        assert!(consumed <= data.len());
        let _ = frame.crc_valid();
        if let Ok(rebuilt) = build_syncframe(frame.raw_frame()) {
            let again = parse_syncframe(&rebuilt).expect("a built frame parses");
            assert_eq!(again.raw_frame(), frame.raw_frame());
        }
    }
});
