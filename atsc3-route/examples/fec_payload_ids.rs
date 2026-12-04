//! Encode and decode the two ROUTE FEC Payload ID layouts.
//!
//! A source-flow packet (LCT `PSI` SPI bit set) carries a 32-bit `start_offset`; a repair-flow
//! packet (SPI clear) carries an 8-bit `SBN` and a 24-bit `ESI`. `RouteFecPayloadId::parse`
//! picks the layout from the SPI bit.
//!
//! ```sh
//! cargo run -p atsc3-route --example fec_payload_ids
//! ```

use atsc3_route::{
    MAX_ESI, ROUTE_FEC_PAYLOAD_ID_LEN, RepairFecPayloadId, RouteFecPayloadId, SourceFecPayloadId,
};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let source = RouteFecPayloadId::Source(SourceFecPayloadId {
        start_offset: 107_008,
    });
    let repair = RouteFecPayloadId::Repair(RepairFecPayloadId {
        sbn: 2,
        esi: MAX_ESI,
    });

    for (label, id, spi) in [("source", source, true), ("repair", repair, false)] {
        let mut wire = [0u8; ROUTE_FEC_PAYLOAD_ID_LEN];
        let written = id.serialize_into(&mut wire)?;
        let parsed = RouteFecPayloadId::parse(&wire[..written], spi)?;
        println!("{label}: {wire:02X?} -> {parsed:?}");
        assert_eq!(parsed, id);
    }
    Ok(())
}
