//! Build a NORM_DATA message (RFC 5740 §4.2.1), serialize it, and parse it back.
//!
//! The common header is read first to learn the message type, then the whole message is parsed
//! with the FEC Payload ID size that the FEC Encoding ID implies (4 bytes here).
//!
//! ```sh
//! cargo run -p rmt-flute --example parse_norm
//! ```

use rmt_flute::{
    FecPayloadId, NORM_FLAG_FILE, NORM_VERSION, NormCommonHeader, NormData, NormMessageType,
    SenderWord,
};

const FEC_ID: u8 = 129;
const FEC_PAYLOAD_ID_LEN: usize = 4;
const NODE_ID: u32 = 0x0A00_0001;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let payload = [0xDE, 0xAD, 0xBE, 0xEF];
    let message = NormData {
        common: NormCommonHeader {
            version: NORM_VERSION,
            message_type: NormMessageType::Data,
            sequence: 7,
            source_id: NODE_ID,
        },
        sender: SenderWord {
            instance_id: 1,
            grtt: 0x20,
            backoff: 4,
            gsize: 2,
        },
        flags: NORM_FLAG_FILE,
        fec_id: FEC_ID,
        object_transport_id: 3,
        fec_payload_id: FecPayloadId::new(&[0x00, 0x00, 0x00, 0x01]),
        extensions: vec![],
        payload: &payload,
    };

    let mut wire = vec![0u8; message.serialized_len()];
    let written = message.serialize_into(&mut wire)?;

    let (common, hdr_len) = NormCommonHeader::parse(&wire[..written])?;
    println!(
        "{} from node {:#010x}, sequence {}, header {} words",
        common.message_type, common.source_id, common.sequence, hdr_len
    );

    let parsed = NormData::parse(&wire[..written], FEC_PAYLOAD_ID_LEN)?;
    println!(
        "object {}, FEC id {}, {} payload bytes",
        parsed.object_transport_id,
        parsed.fec_id,
        parsed.payload.len()
    );
    assert_eq!(parsed, message);
    Ok(())
}
