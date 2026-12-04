#![no_main]

use broadcast_core::Parse;
use cc_data::decode::Cea708Decoder;
use cc_data::decode::SetDepth;
use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    let _ = cc_data::CcData::parse(data);
    let _ = SetDepth::parse(data);
    let mut dec = Cea708Decoder::new();
    dec.push_packet(data);
    let _ = dec.take_damage();
});
