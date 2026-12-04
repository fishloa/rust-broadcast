//! Check an ANC packet against the ST 291-1 word rules, and write the PMT
//! signalling that announces an ST 2038 ANC stream.
//!
//! `AncPacket::build` fills in parity and the checksum from 8-bit values, so
//! its report is clean; a packet whose `DID` parity bit was flipped in
//! transit still parses (parsing never validates) and `validate` names the
//! rule it breaks. The PMT side is the `stream_type`, the `"VANC"`
//! registration identifier and the `anc_data_descriptor`.
//!
//! Run with: `cargo run -p st291 --example validate_and_signal`

use st291::{
    ANC_DATA_DESCRIPTOR_TAG, ANC_STREAM_TYPE, AncDataDescriptor, AncDataPacket, AncPacket,
    VANC_FORMAT_IDENTIFIER_BYTES, ValidationReport,
};

const DID_PARITY_BITS: u16 = 0x300;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let good = AncPacket::build(false, 9, 0, 0x61, 0x01, &[0xCF, 0x01])?;
    let report: ValidationReport = good.validate()?;
    println!("built packet: {report:?}");
    assert!(report.did_parity && report.checksum);

    let mut flipped = good.clone();
    flipped.did ^= DID_PARITY_BITS;
    let pes = AncDataPacket {
        pes_priority: false,
        copyright: false,
        original_or_copy: false,
        pts: 90_000,
        anc_packets: vec![flipped],
        stuffing_bytes: 0,
    };
    let mut bytes = vec![0u8; pes.serialized_len()];
    pes.serialize_into(&mut bytes)?;
    let parsed = AncDataPacket::parse(&bytes)?;
    let report = parsed.anc_packets[0].validate()?;
    println!("damaged packet: {report:?}");
    assert!(!report.did_parity);

    let descriptor = AncDataDescriptor {
        descriptors: Vec::new(),
    };
    let mut descriptor_bytes = vec![0u8; descriptor.serialized_len()];
    descriptor.serialize_into(&mut descriptor_bytes)?;
    assert_eq!(descriptor_bytes[0], ANC_DATA_DESCRIPTOR_TAG);
    assert_eq!(AncDataDescriptor::parse(&descriptor_bytes)?, descriptor);
    println!(
        "PMT entry: stream_type {ANC_STREAM_TYPE:#04X}, registration {:?}, anc_data_descriptor {:02X?}",
        String::from_utf8_lossy(&VANC_FORMAT_IDENTIFIER_BYTES),
        descriptor_bytes
    );
    Ok(())
}
