//! Print what an LCT Codepoint means in ROUTE (A/331 Table A.3.6).
//!
//! Values 1 to 9 carry their delivery-object semantics directly; 128 to 255 are indirected through
//! the signalling the crate does not parse; everything else is reserved.
//!
//! ```sh
//! cargo run -p atsc3-route --example codepoints
//! ```

use atsc3_route::Codepoint;

const FIRST_DIRECT: u8 = 1;
const LAST_DIRECT: u8 = 9;
const FIRST_INDIRECT: u8 = 128;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    for value in FIRST_DIRECT..=LAST_DIRECT {
        let codepoint = Codepoint::from_u8(value);
        let semantics = codepoint
            .known_semantics()
            .ok_or("a direct codepoint has semantics")?;
        println!(
            "CP {value}: {codepoint}; format {}, fragmentation {}, in order: {}",
            semantics.format_id, semantics.frag, semantics.order
        );
    }
    let indirect = Codepoint::from_u8(FIRST_INDIRECT);
    assert!(indirect.is_indirect() && indirect.known_semantics().is_none());
    println!("CP {FIRST_INDIRECT}: {indirect}; semantics come from the SrcFlow.Payload signalling");
    let reserved = Codepoint::from_u8(0);
    assert!(reserved.known_semantics().is_none());
    println!("CP 0: {reserved}");
    Ok(())
}
