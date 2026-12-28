#![no_main]

use broadcast_bitstream::dts_hd::{DtsHdExtensionSubstream, parse_extension_substream};
use libfuzzer_sys::fuzz_target;

// Fuzz the DTS-HD extension substream header parser on arbitrary bytes: the
// header is bit-packed with counts read from the data (asset counts, speaker
// remapping sets, mixing metadata), so every input must give a typed result,
// never a panic or an unbounded loop.
fuzz_target!(|data: &[u8]| {
    if let Ok(Some(exss)) = parse_extension_substream(data) {
        let _ = exss.channels();
        let _ = exss.sample_rate();
        let _ = exss.bit_depth();
        let _ = exss.is_lossless();
        let _ = exss.frame_duration_seconds();
        let _ = exss.stream_construction(true);
        let _ = exss.ddts_frame_duration(48_000);
    }
    for off in [0usize, data.len() / 2] {
        if let Ok(exss) = DtsHdExtensionSubstream::parse(data, off) {
            for asset in exss.assets() {
                let _ = asset.coding_mode();
                let _ = asset.is_lossless();
                let _ = asset.max_sample_rate();
            }
        }
    }
});
