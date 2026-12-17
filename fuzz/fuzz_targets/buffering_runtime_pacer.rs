#![no_main]

use core::time::Duration;

use broadcast_common::clock33::Clock27;
use broadcast_core::stage::Instant;
use buffering_runtime::pacer::{PacerConfig, PcrPacer};
use libfuzzer_sys::fuzz_target;

const CONFIG_LEN: usize = 12;
const OP_LEN: usize = 13;

fn millis(bytes: &[u8], field: usize) -> Duration {
    Duration::from_millis(u64::from(u16::from_le_bytes([
        bytes[field * 2],
        bytes[field * 2 + 1],
    ])))
}

fn config(bytes: &[u8]) -> PacerConfig {
    let mut config = PacerConfig::for_profile(broadcast_core::Profile::Server);
    let setters: [fn(PacerConfig, Duration) -> Result<PacerConfig, _>; 6] = [
        PacerConfig::with_max_anchor_offset,
        PacerConfig::with_drift_rebase_interval,
        PacerConfig::with_drift_rebase_tolerance,
        PacerConfig::with_pcr_step_max,
        PacerConfig::with_behind_threshold,
        PacerConfig::with_offset_settle,
    ];
    for (field, setter) in setters.into_iter().enumerate() {
        config = setter(config, millis(bytes, field)).unwrap_or(config);
    }
    config
}

fuzz_target!(|data: &[u8]| {
    let Some((head, ops)) = data.split_at_checked(CONFIG_LEN) else {
        return;
    };
    let config = config(head);
    let Ok(mut pacer) = PcrPacer::new(config) else {
        return;
    };
    let mut now = 0u64;
    for op in ops.chunks_exact(OP_LEN) {
        let delta = u32::from_le_bytes([op[1], op[2], op[3], op[4]]);
        let ticks = u64::from_le_bytes([op[5], op[6], op[7], op[8], op[9], op[10], op[11], op[12]]);
        now = now.saturating_add(u64::from(delta));
        let now = Instant::from_nanos(now);
        let pcr = (op[0] & 1 == 1).then(|| Clock27::from_27mhz_wrapping(ticks));
        if op[0] & 2 == 2 {
            pacer.on_discontinuity();
        }
        let release = pacer.observe(pcr, now);
        if let Some(at) = release.at() {
            let distance = at
                .saturating_duration_since(now)
                .max(now.saturating_duration_since(at));
            assert!(distance <= config.max_anchor_offset, "{at:?} vs {now:?}");
        }
    }
});
