//! Build a burst with the extended preamble (`Pe`/`Pf`), which ST 337 uses
//! when `data_type` is the extended-type marker, and show that a burst with
//! the marker but no extended words is refused.
//!
//! Run with: `cargo run -p st337 --example extended_burst`

use broadcast_core::{Parse, Serialize};
use st337::{Burst, BurstPreamble, DataMode, EXTENDED_DATA_TYPE_MARKER, ExtendedPreamble};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let payload = [0x10, 0x20, 0x30, 0x40];
    let extended = ExtendedPreamble {
        extended_data_type: 0x0101,
        reserved_pf: 0,
    };
    let burst = Burst::new(
        EXTENDED_DATA_TYPE_MARKER,
        DataMode::Mode16,
        false,
        0,
        0,
        Some(extended),
        &payload,
    )?;
    let bytes = burst.try_to_bytes()?;
    let parsed = Burst::parse(&bytes)?;
    let preamble: BurstPreamble = parsed.preamble;
    println!(
        "data_type {} with Pe {:#06x}: {} preamble bytes, length_code {} bits",
        preamble.data_type,
        preamble.extended.map_or(0, |e| e.extended_data_type),
        preamble.wire_len(),
        preamble.length_code
    );
    assert_eq!(parsed, burst);

    let missing = Burst::new(
        EXTENDED_DATA_TYPE_MARKER,
        DataMode::Mode16,
        false,
        0,
        0,
        None,
        &payload,
    );
    println!(
        "marker without Pe/Pf: {}",
        missing.map_or_else(|e| e.to_string(), |_| "accepted".into())
    );
    Ok(())
}
