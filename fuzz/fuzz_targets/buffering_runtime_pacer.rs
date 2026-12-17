#![no_main]

use broadcast_common::clock33::Clock27;
use broadcast_core::stage::Instant;
use buffering_runtime::pacer::{PacerConfig, PcrPacer};
use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    let config = PacerConfig::for_profile(broadcast_core::Profile::Server);
    let Ok(mut pacer) = PcrPacer::new(config) else {
        return;
    };
    let mut now = 0u64;
    for op in data.chunks_exact(13) {
        let delta = u32::from_le_bytes([op[1], op[2], op[3], op[4]]);
        let ticks = u64::from_le_bytes([op[5], op[6], op[7], op[8], op[9], op[10], op[11], op[12]]);
        now = now.saturating_add(u64::from(delta));
        let pcr = (op[0] & 1 == 1).then(|| Clock27::from_27mhz_wrapping(ticks));
        let release = pacer.observe(pcr, Instant::from_nanos(now));
        if let Some(at) = release.at() {
            assert!(at >= pacer.stats().anchor);
        }
    }
});
