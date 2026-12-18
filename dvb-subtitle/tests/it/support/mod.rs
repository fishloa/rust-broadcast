//! Shared test support: the real subtitle `PES_data_field`s of the committed
//! M6 capture.

use super::fixture_subtitle::{CAPTURES, TNT_5W, subtitle_pes_of};

/// Largest seed the mutation sweep takes, so the byte-by-byte sweep stays
/// quick (the old seed set was 3 fields totalling under 8 kB).
const MAX_SEED_LEN: usize = 4096;

/// Real subtitle `PES_data_field`s from the committed captures (m6, the
/// public tnt-5w, and the private ones when checked out), deduplicated, up
/// to `max_seeds`. Fields longer than `MAX_SEED_LEN` are skipped (the sweep
/// mutates every byte position).
pub fn data_fields(max_seeds: usize) -> Vec<Vec<u8>> {
    let mut out: Vec<Vec<u8>> = Vec::new();
    for (path, pids) in CAPTURES.iter().copied().chain([TNT_5W]) {
        for &pid in pids {
            for (_, payload) in subtitle_pes_of(path, pid) {
                if payload.first() == Some(&0x20)
                    && payload.len() <= MAX_SEED_LEN
                    && !out.iter().any(|o| o == &payload)
                {
                    out.push(payload);
                }
                if out.len() >= max_seeds {
                    return out;
                }
            }
        }
    }
    out
}
