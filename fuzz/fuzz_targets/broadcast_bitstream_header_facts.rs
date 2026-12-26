#![no_main]

use broadcast_bitstream::HdrStaticMetadata;
use broadcast_bitstream::findings::Findings;
use libfuzzer_sys::fuzz_target;

// Header facts read past before: the SEI messages of an H.264 or H.265 NAL
// unit must never panic, and a damaged message costs only itself.
fuzz_target!(|data: &[u8]| {
    let mut findings = Findings::new();
    let mut hevc = HdrStaticMetadata::default();
    hevc.absorb_hevc_sei_nal(data, &mut findings);
    let mut avc = HdrStaticMetadata::default();
    avc.absorb_avc_sei_nal(data, &mut findings);
    let _ = hevc.to_hevc_declarative_sei_nal();
    let _ = avc.to_hevc_declarative_sei_nal();
});
