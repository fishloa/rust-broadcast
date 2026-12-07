#![no_main]

use broadcast_core::{Parse, Serialize};
use cc_data::decode::Cea708Decoder;
use cc_data::decode::SetDepth;
use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    let _ = cc_data::CcData::parse(data);
    if let Ok(command) = SetDepth::parse(data) {
        let bytes = command
            .try_to_bytes()
            .expect("a parsed SetDepth must serialize");
        assert_eq!(
            SetDepth::parse(&bytes).expect("serialized SetDepth must parse"),
            command
        );
    }
    let mut dec = Cea708Decoder::new();
    dec.push_packet(data);
    let _ = dec.take_skipped_counts();
});
