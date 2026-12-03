#![no_main]

use broadcast_bitstream::annexb::iter_annexb_nals;
use broadcast_bitstream::hevc_slice_header::HevcParamSets;
use libfuzzer_sys::fuzz_target;

// Fuzz the H.265 slice-header length reader on arbitrary Annex B bytes: the
// parameter sets and slice NAL units come from the same input, so truncated,
// contradictory and missing parameter sets and oversized Exp-Golomb values are
// all reachable. The reader runs on every video NAL unit the CENC encryptor
// maps and must give a typed error, never a panic, and a length inside the NAL.
fuzz_target!(|data: &[u8]| {
    let nals: Vec<&[u8]> = iter_annexb_nals(data).collect();
    let mut sets = HevcParamSets::new();
    for _ in 0..2 {
        for nal in &nals {
            sets.observe_nal(nal);
            if let Ok(len) = sets.slice_header_len(nal, nal.len(), &mut Vec::new()) {
                assert!(len.nal_bytes() <= nal.len());
            }
        }
    }
});
