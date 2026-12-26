#![no_main]

use broadcast_bitstream::ac4_dsi::Ac4DsiV1;
use broadcast_bitstream::ac4_toc::Ac4Toc;
use broadcast_core::Serialize;
use libfuzzer_sys::fuzz_target;

// Fuzz the AC-4 `ac4_toc()` parser and the `ac4_dsi_v1()` built from a
// parsed TOC (ETSI TS 103 190-2 §6.2.1, Annex E): an arbitrary byte slice
// parses without panicking, and when it yields a TOC the writer gives back
// its bytes, those parse to an equal value, and the built DSI
// round-trips through serialize → parse to an equal record and parse →
// serialize to the same bytes.
fuzz_target!(|data: &[u8]| {
    let Ok(toc) = Ac4Toc::parse(data) else {
        return;
    };
    let written = toc.try_to_bytes().expect("a parsed TOC is writable");
    assert_eq!(toc.toc_bits(), written.len() * 8);
    assert_eq!(written, data[..written.len()]);
    assert_eq!(Ac4Toc::parse(&written).expect("a written TOC parses"), toc);
    let dsi = Ac4DsiV1::from_toc(&toc).into_dsi();
    let Ok(bytes) = dsi.to_bytes() else {
        return;
    };
    let again = Ac4DsiV1::parse(&bytes).expect("built ac4_dsi_v1 parses");
    assert_eq!(again, dsi);
    let reencoded = again.to_bytes().expect("re-serialize");
    assert_eq!(reencoded, bytes);
});
