//! `streaming_probe` — demonstrate the `Insufficient` contract.
//!
//! The subtlest part of the API is the distinction between `Insufficient`
//! ("read more bytes") and `Unknown` ("stop"). This example reads a real TS
//! fixture, then feeds `probe_with_budget` a growing prefix — 64 bytes, then
//! doubling — printing the verdict at each step and stopping at the first
//! `Identified`. The caller's own `PROBE_READ_LEN` cap is what `probe_within`
//! would express as `max_prefix`; a streaming source can use `need_at_least`
//! to decide exactly how much more to buffer before asking again.
//!
//! A TS file is the right choice: its verdict genuinely progresses from
//! `Insufficient` (too few syncs in a short prefix) to `Identified` once enough
//! whole packets are seen — there is no point at which extra bytes stop being
//! useful, which is what `Unknown` would mean.

use container_probe::Probe;

/// Largest prefix this example reads: enough for every probe tier, and far
/// below a full capture.
const PROBE_READ_LEN: usize = 4 << 20;

/// Read at most `PROBE_READ_LEN` bytes of the file.
fn read_prefix(path: &str) -> Result<Vec<u8>, std::io::Error> {
    use std::io::Read;

    let mut file = std::fs::File::open(path)?;
    let mut prefix = vec![0u8; PROBE_READ_LEN];
    let mut filled = 0usize;
    while filled < prefix.len() {
        match file.read(&mut prefix[filled..]) {
            Ok(0) => break,
            Ok(read) => filled += read,
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(e),
        }
    }
    prefix.truncate(filled);
    Ok(prefix)
}

fn main() {
    let path = std::env::args().nth(1).unwrap_or_else(|| {
        // Absolute, via CARGO_MANIFEST_DIR: a bare relative path only resolves
        // when the example happens to be run from the workspace root, so it
        // turns "wrong working directory" into "fixture missing".
        test_fixtures::path("ts/h264-aac.ts")
            .to_string_lossy()
            .into_owned()
    });
    let total = match std::fs::metadata(&path) {
        Ok(metadata) => metadata.len(),
        Err(e) => {
            eprintln!("failed to read {path}: {e}");
            std::process::exit(2);
        }
    };
    let data = match read_prefix(&path) {
        Ok(d) => d,
        Err(e) => {
            eprintln!("failed to read {path}: {e}");
            std::process::exit(2);
        }
    };

    println!("streaming probe of {path} ({total} bytes total)");
    println!("feeding a growing prefix, starting at 64 bytes and doubling:");
    println!("  budget     verdict");

    let mut budget = 64usize;
    loop {
        let p = container_probe::probe_with_budget(&data, budget);
        let full = budget >= data.len() || u64::try_from(budget).unwrap_or(u64::MAX) >= total;
        match &p {
            Probe::Identified {
                format, confidence, ..
            } => {
                println!(
                    "  {budget:<8} IDENTIFIED: {} ({}) — stopping",
                    format.name(),
                    confidence.name()
                );
                break;
            }
            Probe::Insufficient { need_at_least, .. } => {
                println!("  {budget:<8} Insufficient: supply >= {need_at_least} bytes (read more)");
            }
            Probe::Unknown => {
                println!(
                    "  {budget:<8} Unknown — a TS at this prefix would be Insufficient; unexpected"
                );
            }
            Probe::Ambiguous { .. } => {
                println!("  {budget:<8} Ambiguous; stopping");
                break;
            }
            _ => {} // `#[non_exhaustive]` requires a wildcard arm.
        }
        if full {
            println!("  exhausted the buffer at {budget} bytes");
            break;
        }
        budget = budget.saturating_mul(2).min(data.len());
    }
}
