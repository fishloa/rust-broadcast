#![no_main]

use broadcast_core::{Parse, Serialize};
use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    let _ = mpeg_ps::PackHeader::parse(data);
    if let Ok(map) = mpeg_ps::ProgramStreamMap::parse(data) {
        let wire = map.try_to_bytes().expect("a parsed PSM serializes");
        assert_eq!(&wire[..], &data[..wire.len()]);
    }
    let _ = mpeg_ps::program_stream::parse_pack(data);
    // The resyncing walker must terminate and account for every byte.
    let scan = mpeg_ps::program_stream::scan_packs(data);
    let skipped: usize = scan.skipped.iter().map(|s| s.len).sum();
    assert!(skipped + scan.remaining.len() <= data.len());
});
