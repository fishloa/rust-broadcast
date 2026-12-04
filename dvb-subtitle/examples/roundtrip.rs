//! Parse a PES data field, serialise it again and check the bytes are
//! identical.
//!
//! Run with: `cargo run -p dvb-subtitle --example roundtrip`

use broadcast_core::{Parse, Serialize};
use dvb_subtitle::{DATA_IDENTIFIER, END_OF_PES_MARKER, PesDataField, SYNC_BYTE};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let wire = [
        DATA_IDENTIFIER,
        0x00,
        SYNC_BYTE,
        0x14,
        0x00,
        0x01,
        0x00,
        0x05,
        0x30,
        0x02,
        0xCF,
        0x01,
        0x1F,
        SYNC_BYTE,
        0x80,
        0x00,
        0x01,
        0x00,
        0x00,
        END_OF_PES_MARKER,
    ];

    let field = PesDataField::parse(&wire)?;
    let mut rebuilt = vec![0u8; field.serialized_len()];
    let written = field.serialize_into(&mut rebuilt)?;

    assert_eq!(&rebuilt[..written], &wire[..]);
    println!(
        "{} segments, {} bytes, byte-identical after serialise",
        field.segments.len(),
        written
    );
    Ok(())
}
