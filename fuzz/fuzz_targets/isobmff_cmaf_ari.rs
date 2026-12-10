#![no_main]

use broadcast_core::{Parse, ParseWith, Serialize};
use isobmff::cmaf_ari::{CmafAriConfigurationBox, CmafAriMetaDataSampleEntry, CmafAriSample};
use libfuzzer_sys::fuzz_target;

// ISO/IEC 23009-1:2026 Annex M.2: the `carc` configuration, the `cari` sample
// entry, and a sample laid out by the configuration. The first byte splits the
// input; num_tracks and num_quality_indicators read from the box must never
// drive an allocation past the sample's bytes, and whatever parses must
// rewrite byte for byte.
fn boxed(fourcc: [u8; 4], body: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(12 + body.len());
    out.extend_from_slice(&((12 + body.len()) as u32).to_be_bytes());
    out.extend_from_slice(&fourcc);
    out.extend_from_slice(&[0, 0, 0, 0]);
    out.extend_from_slice(body);
    out
}

fn bytes_of(value: &impl Serialize<Error = isobmff::Error>) -> Vec<u8> {
    let mut buf = vec![0u8; value.serialized_len()];
    value.serialize_into(&mut buf).expect("serialize what parsed");
    buf
}

fuzz_target!(|data: &[u8]| {
    let Some((&split, rest)) = data.split_first() else {
        return;
    };
    let at = usize::from(split).min(rest.len());
    let (config_body, sample) = rest.split_at(at);
    let _ = CmafAriMetaDataSampleEntry::parse(data);
    let carc_bytes = boxed(*b"carc", config_body);
    let Ok(carc) = CmafAriConfigurationBox::parse(&carc_bytes) else {
        return;
    };
    assert_eq!(bytes_of(&carc), carc_bytes);
    if let Ok(parsed) = CmafAriSample::parse_with(sample, &carc) {
        assert_eq!(bytes_of(&parsed), sample);
    }
});
