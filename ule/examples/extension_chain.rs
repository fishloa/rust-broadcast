//! Build an SNDU that carries an Optional extension header, then read the chain back.
//!
//! The TimeStamp header (RFC 5163 §3.3, `H-LEN = 3`) sits between the base header and the
//! IPv4 PDU. Parsing the serialized SNDU rebuilds the same `PayloadChain`.
//!
//! ```sh
//! cargo run -p ule --example extension_chain
//! ```

use ule::{ETHERTYPE_IPV4, ExtensionHeader, OptionalHType, PayloadChain, Sndu, TypeField};

const TIMESTAMP_H_LEN: u8 = 3;
const TIMESTAMP_BODY: [u8; 4] = [0x00, 0x00, 0x00, 0x2A];

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let pdu = [0x45u8, 0x00, 0x00, 0x14];
    let timestamp = ExtensionHeader::Optional {
        h_len: TIMESTAMP_H_LEN,
        h_type: OptionalHType::TimeStamp.to_u8(),
        body: TIMESTAMP_BODY.to_vec(),
    };
    let sndu = Sndu {
        dest_address: None,
        payload: PayloadChain {
            headers: vec![timestamp],
            final_type: TypeField::EtherType(ETHERTYPE_IPV4),
            pdu: &pdu,
        },
    };

    let mut wire = vec![0u8; sndu.serialized_len()];
    let written = sndu.serialize_into(&mut wire)?;
    println!("SNDU: {written} bytes, base Type {}", sndu.type_field());

    let parsed = Sndu::parse(&wire[..written])?;
    for header in &parsed.payload.headers {
        if let Some(kind) = header.optional_h_type() {
            println!(
                "optional header {kind}: H-LEN {}, {} bytes on the wire",
                header.h_len(),
                header.wire_len()
            );
        }
    }
    println!(
        "final Type {}, PDU {} bytes",
        parsed.payload.final_type,
        parsed.pdu().len()
    );
    assert_eq!(parsed, sndu);
    Ok(())
}
