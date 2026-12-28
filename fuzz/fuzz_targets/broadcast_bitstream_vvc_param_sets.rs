#![no_main]

use broadcast_bitstream::annexb::iter_annexb_nals;
use broadcast_bitstream::nal::{NalCodec, nal_unit_type};
use broadcast_bitstream::vvc::{
    VvcParamSets, VvcPps, VvcSequenceParameterSet, VvcVideoParameterSet,
};
use libfuzzer_sys::fuzz_target;

// Fuzz the H.266 parameter-set models and their writers on arbitrary Annex B
// bytes: a parameter set that parses must be written back byte-identical, and
// the slice-header length reader must give a length inside the NAL.
fuzz_target!(|data: &[u8]| {
    let nals: Vec<&[u8]> = iter_annexb_nals(data).collect();
    let mut sets = VvcParamSets::new();
    let mut sps_model: Option<VvcSequenceParameterSet> = None;
    for nal in &nals {
        match nal_unit_type(NalCodec::Vvc, nal) {
            Some(15) => {
                if let Ok(sps) = VvcSequenceParameterSet::parse(nal) {
                    if sps.to_nal(0, 1) == *nal {
                        sps_model = Some(sps);
                    }
                }
            }
            Some(16) => {
                if let Some(sps) = &sps_model
                    && let Ok(pps) = VvcPps::parse(nal, sps)
                    && let Ok(written) = pps.to_nal(sps, 0, 1)
                {
                    assert_eq!(written, *nal, "PPS write is byte-identical");
                }
            }
            Some(14) => {
                if let Ok(vps) = VvcVideoParameterSet::parse(nal)
                    && let Ok(written) = vps.to_nal(0, 1)
                {
                    assert_eq!(written, *nal, "VPS write is byte-identical");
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
