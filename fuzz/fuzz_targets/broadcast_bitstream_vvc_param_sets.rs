#![no_main]

use broadcast_bitstream::annexb::iter_annexb_nals;
use broadcast_bitstream::nal::{NalCodec, nal_unit_type};
use broadcast_bitstream::vvc::{
    VvcParamSets, VvcPps, VvcSequenceParameterSet, VvcVideoParameterSet,
};
use libfuzzer_sys::fuzz_target;

// Fuzz the H.266 parameter-set models and their writers on arbitrary Annex B
// bytes: a parameter set that parses is a fixed point of write then parse
// (the model written back reads to the same value), and the slice-header
// length reader gives a length inside the NAL.
fuzz_target!(|data: &[u8]| {
    let nals: Vec<&[u8]> = iter_annexb_nals(data).collect();
    let mut sets = VvcParamSets::new();
    let mut sps_model: Option<VvcSequenceParameterSet> = None;
    for nal in &nals {
        if nal.len() < 2 {
            continue;
        }
        let layer_id = nal[0] & 0x3F;
        let temporal_id_plus1 = nal[1] & 0x07;
        match nal_unit_type(NalCodec::Vvc, nal) {
            Some(15) => {
                if let Ok(sps) = VvcSequenceParameterSet::parse(nal) {
                    let written = sps.to_nal(layer_id, temporal_id_plus1);
                    if let Ok(back) = VvcSequenceParameterSet::parse(&written) {
                        assert_eq!(back, sps, "SPS write is a fixed point");
                        sps_model = Some(sps);
                    }
                }
            }
            Some(16) => {
                if let Some(sps) = &sps_model
                    && let Ok(pps) = VvcPps::parse(nal, sps)
                    && let Ok(written) = pps.to_nal(sps, layer_id, temporal_id_plus1)
                    && let Ok(back) = VvcPps::parse(&written, sps)
                {
                    assert_eq!(back, pps, "PPS write is a fixed point");
                }
            }
            Some(14) => {
                if let Ok(vps) = VvcVideoParameterSet::parse(nal)
                    && let Ok(written) = vps.to_nal(layer_id, temporal_id_plus1)
                    && let Ok(back) = VvcVideoParameterSet::parse(&written)
                {
                    assert_eq!(back, vps, "VPS write is a fixed point");
                }
            }
            Some(0..=11) => {
                sets.observe_nal(nal);
                if let Ok(len) = sets.slice_header_len(nal, nal.len()) {
                    assert!(len.nal_bytes() <= nal.len());
                }
            }
            _ => sets.observe_nal(nal),
        }
    }
});
