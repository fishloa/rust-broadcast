#![no_main]

use broadcast_bitstream::findings::Findings;
use broadcast_bitstream::av1::{
    Av1Limits, ObuHeader, SequenceHeader, walk_annex_b, walk_low_overhead,
};
use libfuzzer_sys::fuzz_target;

// Fuzz the AV1 OBU walkers and the sequence header reader on arbitrary bytes:
// every read must be checked and bounded, with no panic and no unbounded loop.
fuzz_target!(|data: &[u8]| {
    let limits = Av1Limits::new(1024, 1 << 20, 32, 4096, 256);
    let mut findings = Findings::new();
    let obus = walk_low_overhead(data, &limits, &mut findings);
    let _ = walk_annex_b(data, &limits, &mut findings);
    for obu in &obus {
        let _ = ObuHeader::parse(&data[obu.offset()..]);
        if obu.header().obu_type().code() == 1 {
            let _ = SequenceHeader::parse(obu.payload(), &limits);
        }
    }
});
