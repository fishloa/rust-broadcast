//! A serializer refuses a value that does not fit its field instead of
//! writing different bits (the `& MASK` wrap, #4615 and its sweep).

use broadcast_core::{Parse, Serialize};
use isobmff::Error;
use isobmff::av1::Av1ConfigurationBox;
use isobmff::flac::{FlacMetadataBlock, FlacSpecificBox};

const AV1C_BODY: [u8; 4] = [0x81, 0x00, 0x0C, 0x00];

fn refused<T: Serialize<Error = Error>>(value: &T) -> bool {
    let mut out = vec![0u8; value.serialized_len()];
    matches!(value.serialize_into(&mut out), Err(Error::FieldOverflow(_)))
}

#[test]
fn av1c_refuses_fields_wider_than_their_bits() {
    let base = Av1ConfigurationBox::parse(&AV1C_BODY).expect("parse");
    let mut wide = base.clone();
    wide.seq_profile = 8;
    assert!(refused(&wide));
    let mut wide = base.clone();
    wide.seq_level_idx_0 = 32;
    assert!(refused(&wide));
    let mut wide = base.clone();
    wide.chroma_sample_position = 4;
    assert!(refused(&wide));
    let mut wide = base.clone();
    wide.version = 128;
    assert!(refused(&wide));
    assert!(!refused(&base));
}

#[test]
fn flac_refuses_a_block_type_wider_than_seven_bits() {
    let flac = FlacSpecificBox {
        version: 0,
        flags: 0,
        blocks: vec![FlacMetadataBlock {
            last: true,
            block_type: 0x80,
            data: vec![0; 34],
        }],
        trailing: Vec::new(),
    };
    assert!(refused(&flac));
}
